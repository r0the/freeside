use std::{
    env,
    pin::Pin,
    process::Stdio,
    sync::Arc,
    task::{Context, Poll},
    time::Duration,
};

use anyhow::{Result, bail};
use axum::{
    body::Body,
    http::{StatusCode, header::CONTENT_TYPE},
    response::Response,
};
use bytes::Bytes;
use futures_util::Stream;
use tokio::{
    process::{Child, Command},
    sync::{Mutex, OwnedMutexGuard},
    time::{Instant, sleep, timeout},
};

use crate::catalog::Model;

pub struct SplashConfig {
    pub command: String,
    pub port: u16,
    pub api_key: String,
    pub start_timeout: Duration,
    pub shutdown_timeout: Duration,
}

impl SplashConfig {
    pub fn from_env() -> Result<Self> {
        Ok(Self {
            command: env::var("FREESIDE_SPLASH_COMMAND").unwrap_or_else(|_| "splash".to_string()),
            port: env::var("FREESIDE_SPLASH_PORT")
                .unwrap_or_else(|_| "8001".to_string())
                .parse()?,
            api_key: crate::auth::random_token(),
            start_timeout: Duration::from_secs(
                env::var("FREESIDE_SPLASH_START_TIMEOUT_SECONDS")
                    .unwrap_or_else(|_| "300".to_string())
                    .parse()?,
            ),
            shutdown_timeout: Duration::from_secs(
                env::var("FREESIDE_SPLASH_SHUTDOWN_TIMEOUT_SECONDS")
                    .unwrap_or_else(|_| "10".to_string())
                    .parse()?,
            ),
        })
    }
}

pub struct SplashManager {
    config: SplashConfig,
    client: reqwest::Client,
    inner: Arc<Mutex<Inner>>,
}

struct Inner {
    child: Option<Child>,
    current_model: Option<String>,
}

impl SplashManager {
    pub fn new(config: SplashConfig) -> Self {
        Self {
            config,
            client: reqwest::Client::new(),
            inner: Arc::new(Mutex::new(Inner {
                child: None,
                current_model: None,
            })),
        }
    }

    pub async fn shutdown(&self) {
        let mut inner = self.inner.lock().await;
        if let Err(error) = stop_current(&mut inner, &self.config).await {
            eprintln!("Failed to stop Splash: {error:#}");
        }
    }

    pub async fn forward(self: &Arc<Self>, model: Model, body: Vec<u8>) -> Result<Response> {
        let mut guard = self.inner.clone().lock_owned().await;
        if guard.current_model.as_deref() != Some(model.key.as_str()) {
            start_model(&mut guard, &self.config, &self.client, &model).await?;
        }

        let response = self
            .client
            .post(format!(
                "http://127.0.0.1:{}/v1/chat/completions",
                self.config.port
            ))
            .bearer_auth(&self.config.api_key)
            .header(CONTENT_TYPE, "application/json")
            .body(body)
            .send()
            .await?;
        let status = StatusCode::from_u16(response.status().as_u16())?;
        let content_type = response.headers().get(CONTENT_TYPE).cloned();
        let stream: UpstreamStream = Box::pin(response.bytes_stream());
        let leased = LeaseStream {
            stream,
            _guard: guard,
        };
        let mut result = Response::new(Body::from_stream(leased));
        *result.status_mut() = status;
        if let Some(value) = content_type {
            result.headers_mut().insert(CONTENT_TYPE, value);
        }
        Ok(result)
    }
}

async fn start_model(
    inner: &mut Inner,
    config: &SplashConfig,
    client: &reqwest::Client,
    model: &Model,
) -> Result<()> {
    stop_current(inner, config).await?;
    if tokio::net::TcpStream::connect(("127.0.0.1", config.port))
        .await
        .is_ok()
    {
        bail!("Splash port {} is already in use", config.port);
    }
    let mut command = Command::new(&config.command);
    command
        .arg("serve")
        .arg("--offline")
        .arg("--model")
        .arg(&model.id)
        .arg("--port")
        .arg(config.port.to_string())
        .arg("--served-model-name")
        .arg(&model.key)
        .env("SPLASH_API_KEY", &config.api_key)
        .stdin(Stdio::null())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .kill_on_drop(true);
    #[cfg(unix)]
    unsafe {
        command.pre_exec(|| {
            if libc::setpgid(0, 0) == 0 {
                Ok(())
            } else {
                Err(std::io::Error::last_os_error())
            }
        });
    }

    let mut child = command.spawn()?;
    match wait_ready(&mut child, config, client).await {
        Ok(()) => {
            inner.child = Some(child);
            inner.current_model = Some(model.key.clone());
            Ok(())
        }
        Err(error) => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            Err(error)
        }
    }
}

async fn wait_ready(
    child: &mut Child,
    config: &SplashConfig,
    client: &reqwest::Client,
) -> Result<()> {
    let deadline = Instant::now() + config.start_timeout;
    loop {
        if let Some(status) = child.try_wait()? {
            bail!("Splash exited before readiness: {status}");
        }
        let response = client
            .get(format!("http://127.0.0.1:{}/ready", config.port))
            .bearer_auth(&config.api_key)
            .timeout(Duration::from_millis(500))
            .send()
            .await;
        if let Ok(response) = response {
            if response.status().is_success() {
                return Ok(());
            }
        }
        if Instant::now() >= deadline {
            bail!("Splash did not become ready in time");
        }
        sleep(Duration::from_millis(200)).await;
    }
}

async fn stop_current(inner: &mut Inner, config: &SplashConfig) -> Result<()> {
    inner.current_model = None;
    let Some(mut child) = inner.child.take() else {
        return Ok(());
    };
    let pid = child.id();
    #[cfg(unix)]
    if let Some(pid) = pid {
        unsafe {
            libc::kill(-(pid as i32), libc::SIGTERM);
        }
    }
    let exited = timeout(config.shutdown_timeout, child.wait()).await.is_ok();
    if !exited {
        #[cfg(unix)]
        if let Some(pid) = pid {
            unsafe {
                libc::kill(-(pid as i32), libc::SIGKILL);
            }
        }
        let _ = child.kill().await;
        let _ = child.wait().await;
    }
    Ok(())
}

type UpstreamStream =
    Pin<Box<dyn Stream<Item = std::result::Result<Bytes, reqwest::Error>> + Send>>;

struct LeaseStream {
    stream: UpstreamStream,
    _guard: OwnedMutexGuard<Inner>,
}

impl Stream for LeaseStream {
    type Item = std::result::Result<Bytes, reqwest::Error>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.get_mut().stream.as_mut().poll_next(cx)
    }
}
