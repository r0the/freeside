use std::{
    collections::{BTreeMap, VecDeque},
    env, fs,
    future::Future,
    path::{Path, PathBuf},
    pin::Pin,
    process::Stdio,
    sync::{
        Arc, Mutex as StdMutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    task::{Context, Poll},
    time::{Duration, Instant, SystemTime},
};

use anyhow::{Result, bail};
use axum::{
    body::Body,
    http::{StatusCode, header::CONTENT_TYPE},
    response::Response,
};
use bytes::Bytes;
use futures_util::Stream;
use serde_json::{Value, json};
use sqlx::SqlitePool;
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::{Child, Command},
    sync::{Mutex, OwnedRwLockReadGuard, OwnedSemaphorePermit, RwLock, Semaphore, oneshot, watch},
    task::JoinHandle,
    time::{Instant as TokioInstant, sleep, timeout},
};

use crate::{
    catalog::{self, Model},
    splash_output,
    stats::{StatRecord, Stats, now_iso},
};

const LOG_LIMIT: usize = 20_000;

pub struct SplashConfig {
    pub command: String,
    pub port: u16,
    pub api_key: String,
    pub start_timeout: Duration,
    pub shutdown_timeout: Duration,
    /// Total upstream request timeout, including waiting for the response body.
    pub request_timeout: Duration,
    /// Maximum time a request may wait for a concurrency slot or model lease.
    pub queue_timeout: Duration,
    /// Overall timeout for one Splash model preparation process.
    pub download_timeout: Duration,
    pub max_concurrent_requests: usize,
    /// Number of requests allowed to wait for a concurrency slot. Zero disables
    /// queueing while still allowing requests which can start immediately.
    pub max_queued_requests: usize,
}

impl SplashConfig {
    pub fn from_env() -> Result<Self> {
        let request_timeout = duration_from_env("FREESIDE_SPLASH_REQUEST_TIMEOUT_SECONDS", "600")?;
        let queue_timeout = duration_from_env("FREESIDE_SPLASH_QUEUE_TIMEOUT_SECONDS", "30")?;
        let download_timeout =
            duration_from_env("FREESIDE_SPLASH_DOWNLOAD_TIMEOUT_SECONDS", "3600")?;
        let max_concurrent_requests = env::var("FREESIDE_SPLASH_MAX_CONCURRENT_REQUESTS")
            .unwrap_or_else(|_| "4".to_string())
            .parse()?;
        let max_queued_requests = env::var("FREESIDE_SPLASH_MAX_QUEUED_REQUESTS")
            .unwrap_or_else(|_| "32".to_string())
            .parse()?;
        if max_concurrent_requests == 0 {
            bail!("FREESIDE_SPLASH_MAX_CONCURRENT_REQUESTS must be greater than zero");
        }
        Ok(Self {
            command: env::var("FREESIDE_SPLASH_COMMAND").unwrap_or_else(|_| "splash".to_string()),
            port: env::var("FREESIDE_SPLASH_PORT")
                .unwrap_or_else(|_| "8001".to_string())
                .parse()?,
            api_key: crate::auth::random_token(),
            start_timeout: duration_from_env("FREESIDE_SPLASH_START_TIMEOUT_SECONDS", "300")?,
            shutdown_timeout: duration_from_env("FREESIDE_SPLASH_SHUTDOWN_TIMEOUT_SECONDS", "10")?,
            request_timeout,
            queue_timeout,
            download_timeout,
            max_concurrent_requests,
            max_queued_requests,
        })
    }
}

fn duration_from_env(name: &str, default: &str) -> Result<Duration> {
    let seconds: u64 = env::var(name)
        .unwrap_or_else(|_| default.to_string())
        .parse()?;
    if seconds == 0 {
        bail!("{name} must be greater than zero");
    }
    Ok(Duration::from_secs(seconds))
}

pub struct SplashManager {
    config: SplashConfig,
    client: reqwest::Client,
    pool: SqlitePool,
    inner: Arc<Mutex<Inner>>,
    /// Serializes model lifecycle operations (start, switch, stop).
    operation_lock: Arc<Mutex<()>>,
    /// Requests hold read leases for their entire upstream response stream.
    /// Model lifecycle operations hold a write lease instead.
    request_gate: Arc<RwLock<()>>,
    request_slots: Arc<Semaphore>,
    request_queue: Arc<RequestQueue>,
    /// The preparation task and its PID remain tracked until cleanup finishes.
    download_task: Arc<Mutex<Option<JoinHandle<()>>>>,
    lora_downloads: Arc<StdMutex<BTreeMap<String, LoraDownloadState>>>,
    next_lora_download_id: AtomicU64,
    shutdown_tx: watch::Sender<bool>,
    _shutdown_rx: watch::Receiver<bool>,
    shutdown_complete: AtomicBool,
    status: Arc<StdMutex<RuntimeStatus>>,
    logs: Arc<StdMutex<LogBuffer>>,
    stats: Arc<Stats>,
}

struct Inner {
    child: Option<Child>,
    current_model: Option<String>,
}

struct RuntimeStatus {
    phase: String,
    shutting_down: bool,
    error: Option<String>,
    started: Instant,
    proxy_started_at: String,
    ready_at: Option<String>,
    current_model: Option<Model>,
    last_model: Option<Model>,
    last_switch_ms: Option<u64>,
    pid: Option<u32>,
    active: BTreeMap<u64, ActiveRequest>,
    next_request_id: u64,
    memory_samples: VecDeque<Value>,
    upstream: Option<Value>,
    downloads: BTreeMap<String, DownloadState>,
}

struct DownloadState {
    stage: String,
    progress: Option<Value>,
    error: Option<String>,
    cancel: Option<oneshot::Sender<()>>,
    pid: Option<u32>,
}

struct LoraDownloadState {
    id: u64,
    cancel: Option<oneshot::Sender<()>>,
}

struct LoraDownloadGuard {
    downloads: Arc<StdMutex<BTreeMap<String, LoraDownloadState>>>,
    model_key: String,
    id: u64,
}

impl Drop for LoraDownloadGuard {
    fn drop(&mut self) {
        let mut downloads = lock(&self.downloads);
        if downloads
            .get(&self.model_key)
            .is_some_and(|download| download.id == self.id)
        {
            downloads.remove(&self.model_key);
        }
    }
}

struct RequestQueue {
    max_waiting: usize,
    waiting: StdMutex<usize>,
}

struct QueueWaitGuard {
    queue: Arc<RequestQueue>,
    counted: bool,
}

impl QueueWaitGuard {
    fn new(queue: Arc<RequestQueue>) -> Result<Self, ForwardError> {
        let mut waiting = lock(&queue.waiting);
        if *waiting >= queue.max_waiting {
            return Err(ForwardError::QueueFull);
        }
        *waiting += 1;
        drop(waiting);
        Ok(Self {
            queue,
            counted: true,
        })
    }
}

impl Drop for QueueWaitGuard {
    fn drop(&mut self) {
        if self.counted {
            let mut waiting = lock(&self.queue.waiting);
            *waiting = waiting.saturating_sub(1);
            self.counted = false;
        }
    }
}

struct ActiveRequest {
    id: u64,
    path: String,
    model_key: String,
    model_name: String,
    started_at: String,
    started: Instant,
    acquired: bool,
    streaming: bool,
    prefill_stage: String,
    ttft_ms: Option<f64>,
    tokens_in: Option<f64>,
    cached_tokens: Option<f64>,
}

#[derive(Debug)]
pub enum ForwardError {
    QueueFull,
    QueueTimeout,
    ShuttingDown,
    UpstreamTimeout,
    Upstream(String),
}

impl ForwardError {
    fn status_code(&self) -> u16 {
        match self {
            Self::QueueFull | Self::ShuttingDown => StatusCode::SERVICE_UNAVAILABLE.as_u16(),
            Self::QueueTimeout | Self::UpstreamTimeout => StatusCode::GATEWAY_TIMEOUT.as_u16(),
            Self::Upstream(_) => StatusCode::BAD_GATEWAY.as_u16(),
        }
    }

    fn outcome(&self) -> &'static str {
        match self {
            Self::ShuttingDown => "aborted",
            Self::QueueTimeout | Self::UpstreamTimeout => "timeout",
            _ => "failed",
        }
    }
}

impl From<reqwest::Error> for ForwardError {
    fn from(error: reqwest::Error) -> Self {
        if error.is_timeout() {
            Self::UpstreamTimeout
        } else {
            Self::Upstream(error.to_string())
        }
    }
}

impl From<anyhow::Error> for ForwardError {
    fn from(error: anyhow::Error) -> Self {
        let is_timeout = error.chain().any(|cause| {
            cause
                .downcast_ref::<reqwest::Error>()
                .is_some_and(reqwest::Error::is_timeout)
        });
        if is_timeout {
            Self::UpstreamTimeout
        } else {
            Self::Upstream(format!("{error:#}"))
        }
    }
}

struct RequestLease {
    _permit: OwnedSemaphorePermit,
    _gate: OwnedRwLockReadGuard<()>,
}

struct PendingRequestGuard {
    manager: Arc<SplashManager>,
    id: u64,
    armed: bool,
}

impl PendingRequestGuard {
    fn new(manager: Arc<SplashManager>, id: u64) -> Self {
        Self {
            manager,
            id,
            armed: true,
        }
    }

    fn finish(mut self, status_code: u16, outcome: &str) {
        self.armed = false;
        let duration_ms = self.manager.request_duration_ms(self.id);
        self.manager.finish_request(
            self.id,
            status_code,
            Some(outcome.to_string()),
            None,
            duration_ms,
            None,
            None,
            None,
        );
    }

    fn disarm(mut self) {
        self.armed = false;
    }
}

impl Drop for PendingRequestGuard {
    fn drop(&mut self) {
        if self.armed {
            self.armed = false;
            let duration_ms = self.manager.request_duration_ms(self.id);
            self.manager.finish_request(
                self.id,
                StatusCode::SERVICE_UNAVAILABLE.as_u16(),
                Some("aborted".to_string()),
                None,
                duration_ms,
                None,
                None,
                None,
            );
        }
    }
}

struct LogLine {
    seq: u64,
    ts: String,
    line: String,
}

struct LogBuffer {
    instance_id: u64,
    seq: u64,
    lines: VecDeque<LogLine>,
    truncated: bool,
    dropped_lines: u64,
}

impl LogBuffer {
    fn new() -> Self {
        Self {
            instance_id: 0,
            seq: 0,
            lines: VecDeque::new(),
            truncated: false,
            dropped_lines: 0,
        }
    }

    fn reset(&mut self) {
        self.instance_id = self.instance_id.wrapping_add(1).max(1);
        self.seq = 0;
        self.lines.clear();
        self.truncated = false;
        self.dropped_lines = 0;
    }

    fn push(&mut self, line: String) {
        self.seq += 1;
        self.lines.push_back(LogLine {
            seq: self.seq,
            ts: now_iso(),
            line,
        });
        while self.lines.len() > LOG_LIMIT {
            self.lines.pop_front();
            self.dropped_lines += 1;
            self.truncated = true;
        }
    }

    fn metadata(&self) -> Value {
        json!({
            "instanceId": self.instance_id,
            "seq": self.seq,
            "total": self.lines.len(),
            "truncated": self.truncated,
            "droppedLines": self.dropped_lines,
        })
    }

    fn page(&self, after: u64, limit: usize) -> Value {
        let limit = limit.clamp(1, 20_000);
        let mut lines = Vec::new();
        for entry in &self.lines {
            if entry.seq <= after {
                continue;
            }
            lines.push(json!({
                "seq": entry.seq,
                "ts": entry.ts,
                "line": entry.line,
            }));
            if lines.len() >= limit {
                break;
            }
        }
        let next_after = lines
            .last()
            .and_then(|value| value.get("seq"))
            .and_then(Value::as_u64)
            .unwrap_or(after);
        let has_more = next_after < self.seq;
        json!({
            "instanceId": self.instance_id,
            "seq": self.seq,
            "total": self.lines.len(),
            "truncated": self.truncated,
            "droppedLines": self.dropped_lines,
            "after": after,
            "nextAfter": next_after,
            "hasMore": has_more,
            "lines": lines,
        })
    }
}

impl SplashManager {
    pub fn new(pool: SqlitePool, config: SplashConfig, stats: Arc<Stats>) -> Self {
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(config.request_timeout)
            .build()
            .expect("valid Splash HTTP client configuration");
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let max_concurrent_requests = config.max_concurrent_requests.max(1);
        let max_queued_requests = config.max_queued_requests;
        Self {
            config,
            client,
            pool,
            inner: Arc::new(Mutex::new(Inner {
                child: None,
                current_model: None,
            })),
            operation_lock: Arc::new(Mutex::new(())),
            request_gate: Arc::new(RwLock::new(())),
            request_slots: Arc::new(Semaphore::new(max_concurrent_requests)),
            request_queue: Arc::new(RequestQueue {
                max_waiting: max_queued_requests,
                waiting: StdMutex::new(0),
            }),
            download_task: Arc::new(Mutex::new(None)),
            lora_downloads: Arc::new(StdMutex::new(BTreeMap::new())),
            next_lora_download_id: AtomicU64::new(0),
            shutdown_tx,
            _shutdown_rx: shutdown_rx,
            shutdown_complete: AtomicBool::new(false),
            status: Arc::new(StdMutex::new(RuntimeStatus {
                phase: "stopped".to_string(),
                shutting_down: false,
                error: None,
                started: Instant::now(),
                proxy_started_at: now_iso(),
                ready_at: None,
                current_model: None,
                last_model: None,
                last_switch_ms: None,
                pid: None,
                active: BTreeMap::new(),
                next_request_id: 0,
                memory_samples: VecDeque::new(),
                upstream: None,
                downloads: BTreeMap::new(),
            })),
            logs: Arc::new(StdMutex::new(LogBuffer::new())),
            stats,
        }
    }

    pub fn subscribe_shutdown(&self) -> watch::Receiver<bool> {
        self.shutdown_tx.subscribe()
    }

    pub fn is_shutting_down(&self) -> bool {
        *self._shutdown_rx.borrow()
    }

    /// Marks shutdown before listeners are drained. Queued requests, active
    /// upstream streams and both download implementations observe this signal.
    pub async fn begin_shutdown(&self) {
        {
            let mut status = lock(&self.status);
            status.shutting_down = true;
            if status.phase != "stopped" {
                status.phase = "stopping".to_string();
            }
        }
        let _ = self.shutdown_tx.send(true);

        let model_cancellations = {
            let mut status = lock(&self.status);
            status
                .downloads
                .values_mut()
                .filter(|download| {
                    matches!(
                        download.stage.as_str(),
                        "checking" | "downloading" | "finalizing" | "cancelling"
                    )
                })
                .filter_map(|download| download.cancel.take())
                .collect::<Vec<_>>()
        };
        let lora_cancellations = {
            let mut downloads = lock(&self.lora_downloads);
            downloads
                .values_mut()
                .filter_map(|download| download.cancel.take())
                .collect::<Vec<_>>()
        };
        for cancel in model_cancellations.into_iter().chain(lora_cancellations) {
            let _ = cancel.send(());
        }
    }

    pub async fn shutdown(&self) {
        if self.shutdown_complete.swap(true, Ordering::AcqRel) {
            return;
        }
        self.begin_shutdown().await;

        // A saved JoinHandle lets shutdown wait for normal cancellation, but
        // never wait forever if a process or its cleanup is stuck.
        let handle = self.download_task.lock().await.take();
        if let Some(mut handle) = handle
            && timeout(self.config.shutdown_timeout, &mut handle)
                .await
                .is_err()
        {
            handle.abort();
            let _ = timeout(Duration::from_millis(500), &mut handle).await;
        }

        let stop = async {
            let _operation = self.operation_lock.clone().lock_owned().await;
            let _request = self.request_gate.clone().write_owned().await;
            let mut inner = self.inner.lock().await;
            if let Err(error) = stop_child(&mut inner, &self.config).await {
                eprintln!("Failed to stop Splash: {error:#}");
            }
        };
        if timeout(self.config.shutdown_timeout, stop).await.is_err() {
            eprintln!("Splash shutdown timed out; killing tracked process groups");
        }

        // This also covers a start/switch which was cancelled while holding
        // the inner mutex before its Child could be stored in Inner.
        self.emergency_cleanup();
        let mut status = lock(&self.status);
        status.phase = "stopped".to_string();
        status.shutting_down = true;
        status.current_model = None;
        status.ready_at = None;
        status.pid = None;
        status.downloads.retain(|_, download| {
            !matches!(
                download.stage.as_str(),
                "checking" | "downloading" | "finalizing" | "cancelling"
            )
        });
        for download in status.downloads.values_mut() {
            download.pid = None;
            download.cancel = None;
        }
    }

    fn emergency_cleanup(&self) {
        let status = lock(&self.status);
        let mut pids = Vec::new();
        if let Some(pid) = status.pid {
            pids.push(pid);
        }
        pids.extend(
            status
                .downloads
                .values()
                .filter_map(|download| download.pid),
        );
        for pid in pids {
            signal_process_group(Some(pid), libc::SIGKILL);
        }
    }

    pub fn splash_command(&self) -> &str {
        &self.config.command
    }

    pub fn shutdown_timeout(&self) -> Duration {
        self.config.shutdown_timeout
    }

    pub fn loaded_model_key(&self) -> Option<String> {
        lock(&self.status)
            .current_model
            .as_ref()
            .map(|model| model.key.clone())
    }

    pub fn has_active_requests_for(&self, model_key: &str) -> bool {
        lock(&self.status)
            .active
            .values()
            .any(|request| request.model_key == model_key)
    }

    pub fn is_download_active(&self, model_key: &str) -> bool {
        lock(&self.status)
            .downloads
            .get(model_key)
            .is_some_and(|download| {
                matches!(
                    download.stage.as_str(),
                    "checking" | "downloading" | "finalizing" | "cancelling"
                )
            })
    }

    pub fn model_availability(&self, model_key: &str, model_id: &str) -> Value {
        let status = lock(&self.status);
        availability_json(&status, model_key, model_id)
    }

    pub async fn start_download(self: &Arc<Self>, model: Model) -> Result<Value> {
        let mut task_slot = self.download_task.lock().await;
        if let Some(handle) = task_slot.take()
            && !handle.is_finished()
        {
            bail!("The previous download is still cleaning up");
        }
        let mut status = lock(&self.status);
        if status.shutting_down || self.is_shutting_down() {
            bail!("Freeside is shutting down");
        }
        let active = status.downloads.values().any(|download| {
            matches!(
                download.stage.as_str(),
                "downloading" | "checking" | "finalizing" | "cancelling"
            )
        });
        if active {
            bail!("A download is already in progress");
        }
        if crate::dependencies::model_available(&model.hugging_face_id) {
            bail!("Model is already available locally");
        }
        let (cancel_tx, cancel_rx) = oneshot::channel();
        status.downloads.insert(
            model.key.clone(),
            DownloadState {
                stage: "downloading".to_string(),
                progress: Some(json!({
                    "repo": model.hugging_face_id,
                    "file": null,
                })),
                error: None,
                cancel: Some(cancel_tx),
                pid: None,
            },
        );
        let availability = availability_json(&status, &model.key, &model.hugging_face_id);
        drop(status);
        let manager = self.clone();
        let model_for_task = model.clone();
        let handle = tokio::spawn(async move {
            manager.run_download(model_for_task, cancel_rx).await;
        });
        *task_slot = Some(handle);
        drop(task_slot);
        Ok(json!({
            "object": "proxy.download",
            "model": model.name,
            "availability": availability,
        }))
    }

    async fn run_download(self: Arc<Self>, model: Model, mut cancel_rx: oneshot::Receiver<()>) {
        enum DownloadEvent {
            Poll,
            Cancel,
            Shutdown,
            Timeout,
        }
        enum ProbeEvent {
            Ready(bool),
            Cancel,
            Shutdown,
            Timeout,
        }

        let mut shutdown_rx = self.subscribe_shutdown();
        if self.is_shutting_down() || cancel_rx.try_recv().is_ok() {
            lock(&self.status).downloads.remove(&model.key);
            return;
        }
        let prep_port = match std::net::TcpListener::bind(("127.0.0.1", 0))
            .ok()
            .and_then(|listener| listener.local_addr().ok())
            .map(|address| address.port())
        {
            Some(port) => port,
            None => {
                self.finish_download_failure(&model.key, "Could not allocate a port for download");
                return;
            }
        };
        let mut command = Command::new(crate::dependencies::resolve_splash_command(
            &self.config.command,
        ));
        command
            .arg("serve")
            .arg("--model")
            .arg(&model.hugging_face_id)
            .arg("--port")
            .arg(prep_port.to_string())
            .arg("--host")
            .arg("127.0.0.1")
            .arg("--no-webui")
            .env("SPLASH_API_KEY", &self.config.api_key)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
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
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(error) => {
                self.finish_download_failure(
                    &model.key,
                    &format!("Download process could not be started: {error}"),
                );
                return;
            }
        };
        let pid = child.id();
        {
            let mut status = lock(&self.status);
            if let Some(download) = status.downloads.get_mut(&model.key) {
                download.pid = pid;
            }
        }
        // If this task is aborted while waiting or probing, its Drop still
        // terminates the whole process group rather than only the direct child.
        let mut process_guard = ProcessGroupGuard::new(pid);
        let recent: Arc<StdMutex<VecDeque<String>>> = Arc::new(StdMutex::new(VecDeque::new()));
        if let Some(stdout) = child.stdout.take() {
            spawn_download_reader(stdout, self.clone(), model.key.clone(), recent.clone());
        }
        if let Some(stderr) = child.stderr.take() {
            spawn_download_reader(stderr, self.clone(), model.key.clone(), recent.clone());
        }

        let mut success = false;
        let mut cancelled = false;
        let mut failure: Option<String> = None;
        let deadline = sleep(self.config.download_timeout);
        tokio::pin!(deadline);
        loop {
            let event = tokio::select! {
                _ = &mut cancel_rx => DownloadEvent::Cancel,
                _ = wait_for_shutdown(&mut shutdown_rx) => DownloadEvent::Shutdown,
                _ = &mut deadline => DownloadEvent::Timeout,
                _ = sleep(Duration::from_millis(250)) => DownloadEvent::Poll,
            };
            match event {
                DownloadEvent::Poll => {}
                DownloadEvent::Cancel | DownloadEvent::Shutdown => {
                    cancelled = true;
                    break;
                }
                DownloadEvent::Timeout => {
                    failure = Some(format!(
                        "Download timed out after {} seconds",
                        self.config.download_timeout.as_secs()
                    ));
                    break;
                }
            }
            match child.try_wait() {
                Ok(Some(exit)) => {
                    let detail = {
                        let lines = lock(&recent);
                        if lines.is_empty() {
                            String::new()
                        } else {
                            format!(
                                ": {}",
                                lines.iter().cloned().collect::<Vec<_>>().join(" | ")
                            )
                        }
                    };
                    failure = Some(if exit.success() {
                        format!("Download process exited before readiness{detail}")
                    } else {
                        format!("Download process exited ({exit}){detail}")
                    });
                    break;
                }
                Ok(None) => {}
                Err(error) => {
                    failure = Some(format!("Could not inspect download process: {error}"));
                    break;
                }
            }
            let probe = tokio::select! {
                ready = self.probe_ready(prep_port) => ProbeEvent::Ready(ready),
                _ = &mut cancel_rx => ProbeEvent::Cancel,
                _ = wait_for_shutdown(&mut shutdown_rx) => ProbeEvent::Shutdown,
                _ = &mut deadline => ProbeEvent::Timeout,
            };
            match probe {
                ProbeEvent::Ready(true) => {
                    success = true;
                    break;
                }
                ProbeEvent::Ready(false) => {}
                ProbeEvent::Cancel | ProbeEvent::Shutdown => {
                    cancelled = true;
                    break;
                }
                ProbeEvent::Timeout => {
                    failure = Some(format!(
                        "Download timed out after {} seconds",
                        self.config.download_timeout.as_secs()
                    ));
                    break;
                }
            }
        }
        let exited = terminate_child(&mut child, self.config.shutdown_timeout).await;
        if exited {
            process_guard.disarm();
        }
        {
            let mut status = lock(&self.status);
            if let Some(download) = status.downloads.get_mut(&model.key)
                && download.pid == pid
            {
                download.pid = None;
            }
        }
        if cancelled {
            let mut status = lock(&self.status);
            status.downloads.remove(&model.key);
            return;
        }
        if success {
            let mut status = lock(&self.status);
            if let Some(download) = status.downloads.get_mut(&model.key) {
                download.stage = "available".to_string();
                download.progress = None;
                download.error = None;
                download.cancel = None;
                download.pid = None;
            }
        } else {
            let message = failure.unwrap_or_else(|| "Download failed".to_string());
            self.finish_download_failure(&model.key, &message);
        }
    }

    fn finish_download_failure(&self, model_key: &str, message: &str) {
        let mut status = lock(&self.status);
        if let Some(download) = status.downloads.get_mut(model_key) {
            download.stage = "failed".to_string();
            download.error = Some(message.to_string());
            download.cancel = None;
            download.pid = None;
        }
    }

    fn observe_download_line(&self, model_key: &str, line: &str) {
        let observation = splash_output::parse_download_observation(line);
        let percent = observation
            .as_ref()
            .and_then(|observation| observation.percent)
            .or_else(|| splash_output::parse_percent(line));
        if observation.is_none() && percent.is_none() {
            return;
        }
        let mut status = lock(&self.status);
        if let Some(download) = status.downloads.get_mut(model_key)
            && download.stage == "downloading"
        {
            let mut progress = download
                .progress
                .clone()
                .unwrap_or_else(|| json!({ "repo": null, "file": null }));
            if let Some(observation) = observation {
                if let Some(repo) = observation.repo {
                    progress["repo"] = json!(repo);
                }
                if let Some(file) = observation.file {
                    progress["file"] = json!(file);
                }
                if let Some(done_bytes) = observation.done_bytes {
                    progress["doneBytes"] = json!(done_bytes);
                }
                if let Some(total_bytes) = observation.total_bytes {
                    progress["totalBytes"] = json!(total_bytes);
                }
                if let Some(bytes_per_second) = observation.bytes_per_second {
                    progress["bytesPerSecond"] = json!(bytes_per_second);
                }
            }
            if let Some(percent) = percent {
                progress["percent"] = json!(percent);
            }
            download.progress = Some(progress);
        }
    }

    pub async fn cancel_download(&self, model: &Model) -> Result<Value> {
        let mut status = lock(&self.status);
        let Some(download) = status.downloads.get_mut(&model.key) else {
            return Ok(json!({
                "object": "proxy.download.cancel",
                "model": model.name,
                "status": "not_running",
            }));
        };
        match download.stage.as_str() {
            "downloading" | "checking" => {
                download.stage = "cancelling".to_string();
                if let Some(tx) = download.cancel.take() {
                    let _ = tx.send(());
                }
                Ok(json!({
                    "object": "proxy.download.cancel",
                    "model": model.name,
                    "status": "cancelling",
                }))
            }
            "cancelling" => Ok(json!({
                "object": "proxy.download.cancel",
                "model": model.name,
                "status": "cancelling",
            })),
            "available" => bail!("Model is already available locally"),
            "failed" => Ok(json!({
                "object": "proxy.download.cancel",
                "model": model.name,
                "status": "not_running",
            })),
            _ => bail!("The download can no longer be cancelled"),
        }
    }

    pub async fn switch_model(self: &Arc<Self>, model: Model) -> Result<Value> {
        let mut shutdown_rx = self.subscribe_shutdown();
        let switch = self.switch_model_inner(model);
        tokio::select! {
            result = switch => result,
            _ = wait_for_shutdown(&mut shutdown_rx) => bail!("Freeside is shutting down"),
        }
    }

    async fn switch_model_inner(self: &Arc<Self>, model: Model) -> Result<Value> {
        let _operation = self.operation_lock.clone().lock_owned().await;
        let already_current = {
            let inner = self.inner.lock().await;
            inner.current_model.as_deref() == Some(model.key.as_str())
        };
        if !already_current && !self.model_ready_locally(&model) {
            bail!("Model is not available locally; download it first");
        }
        if !already_current {
            let _request = self.request_gate.clone().write_owned().await;
            let mut inner = self.inner.lock().await;
            if inner.current_model.as_deref() != Some(model.key.as_str()) {
                self.start_model(&mut inner, &model).await?;
            }
        }
        let phase = lock(&self.status).phase.clone();
        Ok(json!({
            "object": "proxy.switch",
            "model": model.name,
            "upstreamModel": model.hugging_face_id,
            "phase": phase,
        }))
    }

    fn model_ready_locally(&self, model: &Model) -> bool {
        let status = lock(&self.status);
        if let Some(download) = status.downloads.get(&model.key) {
            return download.stage == "available";
        }
        drop(status);
        crate::dependencies::model_available(&model.hugging_face_id)
    }

    pub async fn lora_availability(&self, model: &Model) -> Result<Value> {
        let lora = self.model_lora(model).await?;
        let available_lora = lora.clone();
        let available =
            tokio::task::spawn_blocking(move || crate::lora::availability(&available_lora))
                .await
                .map_err(|error| anyhow::anyhow!("LoRA task failed: {error}"))?
                .map_err(anyhow::Error::msg)?;
        Ok(json!({
            "object": "model.lora",
            "key": model.key,
            "id": lora.id,
            "available": available,
        }))
    }

    pub async fn download_lora(&self, model: &Model) -> Result<Value> {
        let lora = self.model_lora(model).await?;
        if self.is_shutting_down() || lock(&self.status).shutting_down {
            bail!("Freeside is shutting down");
        }
        let id = self.next_lora_download_id.fetch_add(1, Ordering::Relaxed) + 1;
        let (cancel_tx, mut cancel_rx) = oneshot::channel();
        {
            let mut downloads = lock(&self.lora_downloads);
            if downloads.contains_key(&model.key) {
                bail!("A LoRA download is already in progress for this model");
            }
            downloads.insert(
                model.key.clone(),
                LoraDownloadState {
                    id,
                    cancel: Some(cancel_tx),
                },
            );
        }
        let _guard = LoraDownloadGuard {
            downloads: self.lora_downloads.clone(),
            model_key: model.key.clone(),
            id,
        };
        let mut shutdown_rx = self.subscribe_shutdown();
        let result = tokio::select! {
            result = crate::lora::ensure_downloaded_with_timeout(&lora, self.config.download_timeout) => result,
            _ = &mut cancel_rx => {
                return Err(anyhow::anyhow!("LoRA download cancelled"));
            }
            _ = wait_for_shutdown(&mut shutdown_rx) => {
                return Err(anyhow::anyhow!("LoRA download cancelled because Freeside is shutting down"));
            }
        };
        result.map_err(anyhow::Error::msg)?;
        Ok(json!({
            "object": "model.lora.download",
            "key": model.key,
            "id": lora.id,
            "available": true,
        }))
    }

    pub async fn cancel_lora_download(&self, model: &Model) -> Result<Value> {
        let mut downloads = lock(&self.lora_downloads);
        let Some(download) = downloads.get_mut(&model.key) else {
            return Ok(json!({
                "object": "model.lora.download.cancel",
                "model": model.name,
                "status": "not_running",
            }));
        };
        if let Some(cancel) = download.cancel.take() {
            let _ = cancel.send(());
        }
        Ok(json!({
            "object": "model.lora.download.cancel",
            "model": model.name,
            "status": "cancelling",
        }))
    }

    async fn model_lora(&self, model: &Model) -> Result<crate::catalog::Lora> {
        let info = catalog::get(&self.pool, &model.key)
            .await?
            .ok_or_else(|| anyhow::anyhow!("Model not found"))?;
        info.lora
            .ok_or_else(|| anyhow::anyhow!("Model has no LoRA adapter"))
    }

    async fn acquire_request_lease(
        &self,
        request_id: u64,
        model: &Model,
    ) -> Result<RequestLease, ForwardError> {
        let mut shutdown_rx = self.subscribe_shutdown();
        let acquisition = self.acquire_request_lease_inner(request_id, model);
        tokio::select! {
            result = acquisition => result,
            _ = wait_for_shutdown(&mut shutdown_rx) => Err(ForwardError::ShuttingDown),
            _ = sleep(self.config.queue_timeout) => Err(ForwardError::QueueTimeout),
        }
    }

    async fn acquire_request_lease_inner(
        &self,
        request_id: u64,
        model: &Model,
    ) -> Result<RequestLease, ForwardError> {
        // Try immediately first so a full queue does not reject requests which
        // can already start. Only actual semaphore waiters consume queue slots.
        let permit = match self.request_slots.clone().try_acquire_owned() {
            Ok(permit) => permit,
            Err(_) => {
                let queue_guard = QueueWaitGuard::new(self.request_queue.clone())?;
                let permit = self
                    .request_slots
                    .clone()
                    .acquire_owned()
                    .await
                    .map_err(|_| ForwardError::ShuttingDown)?;
                drop(queue_guard);
                permit
            }
        };

        // Keep the operation lock until the read lease is held. This prevents a
        // model switch between checking the loaded model and forwarding.
        let _operation = self.operation_lock.clone().lock_owned().await;
        let current_model = {
            let inner = self.inner.lock().await;
            inner.current_model.clone()
        };
        if current_model.as_deref() == Some(model.key.as_str()) {
            let read_guard = self.request_gate.clone().read_owned().await;
            if self.is_shutting_down() {
                return Err(ForwardError::ShuttingDown);
            }
            self.mark_acquired(request_id);
            return Ok(RequestLease {
                _permit: permit,
                _gate: read_guard,
            });
        }

        // A model change needs exclusive access. Other requests wait on the
        // operation lock, so existing readers can drain without new readers
        // arriving while the write lease is waiting.
        let write_guard = self.request_gate.clone().write_owned().await;
        {
            let mut inner = self.inner.lock().await;
            if inner.current_model.as_deref() != Some(model.key.as_str()) {
                self.start_model(&mut inner, model)
                    .await
                    .map_err(ForwardError::from)?;
            }
        }
        drop(write_guard);

        // The operation lock is still held, so no other lifecycle operation
        // can change the model before this request gets its read lease.
        let read_guard = self.request_gate.clone().read_owned().await;
        if self.is_shutting_down() {
            return Err(ForwardError::ShuttingDown);
        }
        self.mark_acquired(request_id);
        Ok(RequestLease {
            _permit: permit,
            _gate: read_guard,
        })
    }

    pub async fn forward_request(
        self: &Arc<Self>,
        model: Model,
        body: Vec<u8>,
        path: String,
        streaming: bool,
    ) -> Result<Response, ForwardError> {
        let (request_id, request_started) = self.begin_request(&model, path, streaming)?;
        let pending = PendingRequestGuard::new(self.clone(), request_id);
        let lease = match self.acquire_request_lease(request_id, &model).await {
            Ok(lease) => lease,
            Err(error) => {
                pending.finish(error.status_code(), error.outcome());
                return Err(error);
            }
        };

        let response = {
            let mut shutdown_rx = self.subscribe_shutdown();
            tokio::select! {
                response = self
                    .client
                    .post(format!(
                        "http://127.0.0.1:{}/v1/chat/completions",
                        self.config.port
                    ))
                    .bearer_auth(&self.config.api_key)
                    .header(CONTENT_TYPE, "application/json")
                    .body(body)
                    .send() => response,
                _ = sleep(self.config.request_timeout) => {
                    let error = ForwardError::UpstreamTimeout;
                    pending.finish(error.status_code(), error.outcome());
                    return Err(error);
                }
                _ = wait_for_shutdown(&mut shutdown_rx) => {
                    let error = ForwardError::ShuttingDown;
                    pending.finish(error.status_code(), error.outcome());
                    return Err(error);
                }
            }
        };
        let response = match response {
            Ok(response) => response,
            Err(error) => {
                let error = ForwardError::from(error);
                pending.finish(error.status_code(), error.outcome());
                return Err(error);
            }
        };
        let status_code = match StatusCode::from_u16(response.status().as_u16()) {
            Ok(status_code) => status_code,
            Err(error) => {
                let error = ForwardError::Upstream(error.to_string());
                pending.finish(error.status_code(), error.outcome());
                return Err(error);
            }
        };
        let content_type = response.headers().get(CONTENT_TYPE).cloned();
        let response_streaming = streaming
            || content_type
                .as_ref()
                .and_then(|value| value.to_str().ok())
                .is_some_and(|value| value.contains("text/event-stream"));
        let stream: UpstreamStream = Box::pin(response.bytes_stream());
        let observer = RequestObserver {
            manager: self.clone(),
            request_id,
            status_code,
            started: request_started,
            streaming: response_streaming,
            first_byte_at: None,
            finished: false,
            sse_buffer: Vec::new(),
            json_buffer: Vec::new(),
            usage: None,
            timings: RequestTimings::default(),
        };
        pending.disarm();
        let leased = LeaseStream::new(stream, lease, observer, self.subscribe_shutdown());
        let mut result = Response::new(Body::from_stream(leased));
        *result.status_mut() = status_code;
        if let Some(value) = content_type {
            result.headers_mut().insert(CONTENT_TYPE, value);
        }
        Ok(result)
    }

    fn begin_request(
        &self,
        model: &Model,
        path: String,
        streaming: bool,
    ) -> Result<(u64, Instant), ForwardError> {
        let mut status = lock(&self.status);
        if status.shutting_down || self.is_shutting_down() {
            return Err(ForwardError::ShuttingDown);
        }
        status.next_request_id += 1;
        let id = status.next_request_id;
        let started = Instant::now();
        status.active.insert(
            id,
            ActiveRequest {
                id,
                path,
                model_key: model.key.clone(),
                model_name: model.name.clone(),
                started_at: now_iso(),
                started,
                acquired: false,
                streaming,
                prefill_stage: if streaming {
                    "prefilling"
                } else {
                    "not_streaming"
                }
                .to_string(),
                ttft_ms: None,
                tokens_in: None,
                cached_tokens: None,
            },
        );
        Ok((id, started))
    }

    fn mark_acquired(&self, id: u64) {
        let mut status = lock(&self.status);
        if let Some(request) = status.active.get_mut(&id) {
            request.acquired = true;
        }
    }

    fn mark_decoding(&self, id: u64, ttft_ms: f64) {
        let mut status = lock(&self.status);
        if let Some(request) = status.active.get_mut(&id)
            && request.streaming
            && request.prefill_stage == "prefilling"
        {
            request.prefill_stage = "decoding".to_string();
            request.ttft_ms = Some(ttft_ms);
        }
    }

    fn update_active_tokens(&self, id: u64, tokens_in: Option<f64>, cached_tokens: Option<f64>) {
        let mut status = lock(&self.status);
        if let Some(request) = status.active.get_mut(&id) {
            if tokens_in.is_some() {
                request.tokens_in = tokens_in;
            }
            if cached_tokens.is_some() {
                request.cached_tokens = cached_tokens;
            }
        }
    }

    fn request_duration_ms(&self, id: u64) -> f64 {
        let status = lock(&self.status);
        status
            .active
            .get(&id)
            .map(|request| request.started.elapsed().as_secs_f64() * 1000.0)
            .unwrap_or(0.0)
    }

    #[allow(clippy::too_many_arguments)]
    fn finish_request(
        &self,
        id: u64,
        status_code: u16,
        forced_outcome: Option<String>,
        usage: Option<(Option<f64>, Option<f64>)>,
        duration_ms: f64,
        ttft_ms: Option<f64>,
        prefill_tok_per_sec: Option<f64>,
        decode_tok_per_sec: Option<f64>,
    ) {
        let request = {
            let mut status = lock(&self.status);
            status.active.remove(&id)
        };
        let Some(request) = request else {
            return;
        };
        let outcome = forced_outcome.unwrap_or_else(|| {
            if (200..300).contains(&status_code) {
                "ok".to_string()
            } else {
                "failed".to_string()
            }
        });
        let (tokens_in, tokens_out) = usage.unwrap_or((None, None));
        self.stats.record(StatRecord {
            finished_ms: chrono::Utc::now().timestamp_millis(),
            model_key: Some(request.model_key),
            model: request.model_name,
            duration_ms,
            outcome,
            tokens_in,
            tokens_out,
            ttft_ms,
            prefill_tok_per_sec,
            decode_tok_per_sec,
        });
    }

    async fn start_model(&self, inner: &mut Inner, model: &Model) -> Result<()> {
        let previous = {
            let mut status = lock(&self.status);
            status.phase = "stopping".to_string();
            status.current_model.take()
        };
        stop_child(inner, &self.config).await?;
        {
            let mut status = lock(&self.status);
            status.phase = "starting".to_string();
            status.error = None;
            status.ready_at = None;
            status.pid = None;
            if let Some(previous) = previous
                && previous.key != model.key
            {
                status.last_model = Some(previous);
            }
            lock(&self.logs).reset();
        }

        if tokio::net::TcpStream::connect(("127.0.0.1", self.config.port))
            .await
            .is_ok()
        {
            let message = format!("Splash port {} is already in use", self.config.port);
            self.mark_start_failure(&message, model, Instant::now());
            bail!(message);
        }

        let started_instant = Instant::now();
        let started_at = now_iso();
        let lora_path = match catalog::get(&self.pool, &model.key).await {
            Ok(Some(info)) => match info.lora.as_ref().map(crate::lora::path_for) {
                Some(Ok(path)) => Some(path),
                Some(Err(error)) => {
                    let message = format!("Invalid LoRA configuration: {error}");
                    self.mark_start_failure(&message, model, started_instant);
                    bail!(message);
                }
                None => None,
            },
            Ok(None) => None,
            Err(error) => {
                let message = format!("Could not load model configuration: {error:#}");
                self.mark_start_failure(&message, model, started_instant);
                bail!(message);
            }
        };
        let mut command = Command::new(crate::dependencies::resolve_splash_command(
            &self.config.command,
        ));
        command
            .arg("serve")
            .arg("--offline")
            .arg("--model")
            .arg(&model.hugging_face_id)
            .arg("--port")
            .arg(self.config.port.to_string())
            .arg("--served-model-name")
            .arg(&model.key)
            .env("SPLASH_API_KEY", &self.config.api_key);
        if let Some(path) = &lora_path {
            command.arg("--lora").arg(path);
        }
        command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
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
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(error) => {
                let message = format!("Failed to start Splash: {error}");
                self.mark_start_failure(&message, model, started_instant);
                return Err(error.into());
            }
        };
        let pid = child.id();
        lock(&self.status).pid = pid;
        let mut process_guard = ProcessGroupGuard::new(pid);
        if let Some(stdout) = child.stdout.take() {
            spawn_log_reader(stdout, self.logs.clone());
        }
        if let Some(stderr) = child.stderr.take() {
            spawn_log_reader(stderr, self.logs.clone());
        }

        match wait_ready(
            &mut child,
            &self.config,
            &self.client,
            self.subscribe_shutdown(),
        )
        .await
        {
            Ok(()) => {
                let ready_at = now_iso();
                let duration_ms = started_instant.elapsed().as_millis() as u64;
                inner.child = Some(child);
                process_guard.disarm();
                inner.current_model = Some(model.key.clone());
                {
                    let mut status = lock(&self.status);
                    status.phase = "ready".to_string();
                    status.ready_at = Some(ready_at.clone());
                    status.current_model = Some(model.clone());
                    status.pid = pid;
                    if status.last_model.is_some() {
                        status.last_switch_ms = Some(duration_ms);
                    }
                }
                self.stats.record_model_start(json!({
                    "model": model.name,
                    "modelKey": model.key,
                    "upstreamModel": model.hugging_face_id,
                    "startedAt": started_at,
                    "readyAt": ready_at,
                    "durationMs": duration_ms,
                    "outcome": "ready",
                    "error": null,
                }));
                Ok(())
            }
            Err(error) => {
                let exited = terminate_child(&mut child, self.config.shutdown_timeout).await;
                if exited {
                    process_guard.disarm();
                }
                let message = format!("{error:#}");
                self.mark_start_failure(&message, model, started_instant);
                Err(error)
            }
        }
    }

    fn mark_start_failure(&self, message: &str, model: &Model, started: Instant) {
        let duration_ms = started.elapsed().as_millis() as u64;
        {
            let mut status = lock(&self.status);
            status.phase = "failed".to_string();
            status.error = Some(message.to_string());
            status.current_model = None;
            status.ready_at = None;
            status.pid = None;
        }
        self.stats.record_model_start(json!({
            "model": model.name,
            "modelKey": model.key,
            "upstreamModel": model.hugging_face_id,
            "startedAt": now_iso(),
            "readyAt": null,
            "durationMs": duration_ms,
            "outcome": "failed",
            "error": message,
        }));
    }

    pub async fn status_snapshot(&self, range: &str) -> Value {
        let ready = {
            let status = lock(&self.status);
            status.phase == "ready"
        };
        let upstream = if ready {
            self.fetch_upstream_status().await
        } else {
            None
        };
        // Host memory is collected outside the status lock. This mirrors the
        // old Freeside sampler and enables the host-based memory breakdown.
        let host = if upstream.is_some() {
            tokio::task::spawn_blocking(sample_host_memory)
                .await
                .ok()
                .flatten()
        } else {
            None
        };
        let stats_value = self.stats.snapshot(range);
        let models_info = catalog::list(&self.pool).await.unwrap_or_default();
        let log_metadata = lock(&self.logs).metadata();
        let now = Instant::now();

        let (
            phase,
            current_name,
            default_name,
            active_json,
            queued_json,
            active_count,
            queued_count,
            models_json,
            memory_samples,
            last_model,
            last_switch_ms,
            pid,
            error,
        ) = {
            let mut status = lock(&self.status);
            if let Some(upstream_value) = &upstream {
                status.upstream = Some(upstream_value.clone());
                if let Some(sample) = memory_sample(upstream_value, &status, host.as_ref()) {
                    status.memory_samples.push_back(sample);
                    while status.memory_samples.len() > 600 {
                        status.memory_samples.pop_front();
                    }
                }
            } else {
                status.upstream = None;
            }
            let phase = status.phase.clone();
            let current_key = status.current_model.as_ref().map(|model| model.key.clone());
            let current_name = status
                .current_model
                .as_ref()
                .map(|model| model.name.clone());
            let default_name = models_info
                .iter()
                .find(|model| model.is_default)
                .map(|model| model.name.clone());
            let active_json: Vec<Value> = status
                .active
                .values()
                .filter(|request| request.acquired)
                .map(|request| {
                    let duration_ms = now.duration_since(request.started).as_secs_f64() * 1000.0;
                    json!({
                        "id": request.id,
                        "path": request.path,
                        "model": request.model_name,
                        "modelKey": request.model_key,
                        "startedAt": request.started_at,
                        "durationMs": duration_ms.round(),
                        "tokensIn": request.tokens_in.map(|value| value as i64),
                        "cachedTokens": request.cached_tokens.map(|value| value as i64),
                        "streaming": request.streaming,
                        "ttftMs": request.ttft_ms,
                        "prefillStage": request.prefill_stage,
                        "effort": null,
                    })
                })
                .collect();
            let active_count = active_json.len();
            let mut groups: BTreeMap<String, (String, u64, Instant)> = BTreeMap::new();
            for request in status.active.values().filter(|request| !request.acquired) {
                let entry = groups
                    .entry(request.model_key.clone())
                    .or_insert_with(|| (request.model_name.clone(), 0, request.started));
                entry.1 += 1;
                if request.started < entry.2 {
                    entry.2 = request.started;
                }
            }
            let queued_count = groups.values().map(|(_, count, _)| *count).sum::<u64>();
            let queued_json: Vec<Value> = groups
                .into_iter()
                .map(|(key, (name, count, oldest))| {
                    json!({
                        "model": name,
                        "modelKey": key,
                        "count": count,
                        "oldestWaitMs": now.duration_since(oldest).as_millis() as u64,
                    })
                })
                .collect();
            let models_json: Vec<Value> = models_info
                .iter()
                .map(|model| {
                    let is_current = current_key.as_deref() == Some(model.key.as_str());
                    let state = if is_current {
                        match phase.as_str() {
                            "ready" => "ready",
                            "starting" => "starting",
                            "stopping" => "stopping",
                            "failed" => "failed",
                            _ => "not_loaded",
                        }
                    } else {
                        "not_loaded"
                    };
                    let last_error = if is_current && phase == "failed" {
                        status.error.clone()
                    } else {
                        None
                    };
                    json!({
                        "name": model.name,
                        "id": model.id,
                        "huggingFaceId": model.hugging_face_id,
                        "upstreamId": model.hugging_face_id,
                        "modelKey": model.key,
                        "lora": model.lora.as_ref().map(|lora| lora.id.clone()),
                        "active": is_current && phase == "ready",
                        "current": is_current,
                        "default": model.is_default,
                        "configured": true,
                        "state": state,
                        "lastError": last_error,
                        "availability": availability_json(&status, &model.key, &model.hugging_face_id)
                    })
                })
                .collect();
            let memory_samples: Vec<Value> = status.memory_samples.iter().cloned().collect();
            (
                phase,
                current_name,
                default_name,
                active_json,
                queued_json,
                active_count,
                queued_count,
                models_json,
                memory_samples,
                status.last_model.as_ref().map(|model| model.name.clone()),
                status.last_switch_ms,
                status.pid,
                status.error.clone(),
            )
        };

        let memory = json!({
            "intervalMs": 3000,
            "maxSamples": 600,
            "samples": memory_samples,
        });
        let proxy = json!({
            "version": env!("CARGO_PKG_VERSION"),
            "phase": phase,
            "currentModel": current_name,
            "defaultModel": default_name,
            "lastModel": last_model,
            "upstreamModel": None::<String>,
            "listen": format!("127.0.0.1:{}", self.config.port),
            "pid": pid,
            "activeRequests": active_count,
            "queuedRequests": queued_count,
            "uptimeMs": lock(&self.status).started.elapsed().as_millis() as u64,
            "proxyStartedAt": lock(&self.status).proxy_started_at.clone(),
            "lastSwitchMs": last_switch_ms,
            "pendingSwitch": null,
            "shuttingDown": lock(&self.status).shutting_down,
            "controlEnabled": true,
            "error": error,
            "loading": null,
            "active": active_json,
            "queued": queued_json,
            "models": models_json,
            "stats": stats_value,
        });
        json!({
            "proxy": proxy,
            "stats": stats_value,
            "upstream": upstream,
            "memory": memory,
            "splashLog": log_metadata,
        })
    }

    async fn probe_ready(&self, port: u16) -> bool {
        let response = self
            .client
            .get(format!("http://127.0.0.1:{port}/ready"))
            .bearer_auth(&self.config.api_key)
            .timeout(Duration::from_millis(300))
            .send()
            .await;
        matches!(response, Ok(response) if response.status().is_success())
    }

    async fn fetch_upstream_status(&self) -> Option<Value> {
        let url = format!("http://127.0.0.1:{}/status", self.config.port);
        let response = self
            .client
            .get(url)
            .timeout(Duration::from_millis(1500))
            .bearer_auth(&self.config.api_key)
            .send()
            .await
            .ok()?;
        if !response.status().is_success() {
            return None;
        }
        let bytes = response.bytes().await.ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    /// Fetches the metadata Splash reports for the loaded model in `/v1/models`.
    pub async fn fetch_upstream_model_capabilities(
        &self,
    ) -> Option<(String, catalog::ModelCapabilities)> {
        let (ready, loaded_key) = {
            let status = lock(&self.status);
            (
                status.phase == "ready",
                status.current_model.as_ref().map(|model| model.key.clone()),
            )
        };
        if !ready {
            return None;
        }
        let url = format!("http://127.0.0.1:{}/v1/models", self.config.port);
        let response = self
            .client
            .get(url)
            .timeout(Duration::from_millis(1500))
            .bearer_auth(&self.config.api_key)
            .send()
            .await
            .ok()?;
        if !response.status().is_success() {
            return None;
        }
        let bytes = response.bytes().await.ok()?;
        let value: Value = serde_json::from_slice(&bytes).ok()?;
        map_splash_models(&value, loaded_key.as_deref())
    }

    pub fn stats_snapshot(&self, range: &str) -> Value {
        self.stats.snapshot(range)
    }

    pub fn log_page(&self, after: u64, limit: usize) -> Value {
        lock(&self.logs).page(after, limit)
    }
}

fn lock<T>(mutex: &StdMutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Maps Splash's `/v1/models` response to the catalog model key and capabilities.
pub fn map_splash_models(
    value: &Value,
    loaded_key: Option<&str>,
) -> Option<(String, catalog::ModelCapabilities)> {
    let data = value.get("data")?.as_array()?;
    // Splash lists the loaded model under its upstream id first and the served
    // name (`model.key`) as an additional entry; prefer the served-name entry.
    let (entry, key) = if let Some(loaded_key) = loaded_key {
        let entry = data
            .iter()
            .find(|entry| entry.get("id").and_then(Value::as_str) == Some(loaded_key))
            .or_else(|| data.first())?;
        (entry, loaded_key.to_string())
    } else {
        let entry = data.first()?;
        (entry, entry.get("id").and_then(Value::as_str)?.to_string())
    };
    let capabilities = map_splash_capabilities(entry);
    if capabilities.is_empty() {
        return None;
    }
    Some((key, capabilities))
}

pub fn map_splash_capabilities(entry: &Value) -> catalog::ModelCapabilities {
    let context_length = entry
        .get("context_length")
        .and_then(Value::as_u64)
        .filter(|value| *value > 0);
    let input_modalities = entry
        .get("input_modalities")
        .and_then(Value::as_array)
        .map(|values| {
            let mut modalities: Vec<String> = Vec::new();
            for value in values.iter().filter_map(Value::as_str) {
                let mapped = match value {
                    "pdf" => "file",
                    other => other,
                };
                if matches!(mapped, "text" | "image" | "audio" | "file" | "video")
                    && !modalities.iter().any(|item| item == mapped)
                {
                    modalities.push(mapped.to_string());
                }
            }
            modalities
        })
        .filter(|modalities| !modalities.is_empty());
    let reasoning = entry.get("reasoning").and_then(map_splash_reasoning);
    catalog::ModelCapabilities {
        context_length,
        input_modalities,
        reasoning,
    }
}

fn map_splash_reasoning(reasoning: &Value) -> Option<catalog::ReasoningCapabilities> {
    // Splash reports `thinks: null` for models whose chat format has no
    // reasoning switch; those have no reasoning metadata.
    let thinks = reasoning.get("thinks")?.as_bool()?;
    let off = reasoning
        .get("off")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mut supported_efforts: Vec<String> = Vec::new();
    if off {
        supported_efforts.push("none".to_string());
    }
    if let Some(efforts) = reasoning.get("efforts").and_then(Value::as_array) {
        for effort in efforts.iter().filter_map(Value::as_str) {
            if !effort.is_empty() && !supported_efforts.iter().any(|item| item == effort) {
                supported_efforts.push(effort.to_string());
            }
        }
    }
    let default_effort = reasoning
        .get("default")
        .and_then(Value::as_str)
        .filter(|default| supported_efforts.iter().any(|effort| effort == default))
        .map(str::to_string);
    Some(catalog::ReasoningCapabilities {
        default_enabled: thinks,
        mandatory: !off,
        supported_efforts,
        default_effort,
    })
}

/// Fills missing capabilities of all catalog models from Splash's installed
/// model store without loading any model. Existing values are kept; only
/// missing parts are added.
pub async fn repair_missing_capabilities(pool: &SqlitePool) -> Result<usize> {
    let Some(root) = splash_models_root() else {
        return Ok(0);
    };
    repair_missing_capabilities_in(pool, &root).await
}

async fn repair_missing_capabilities_in(pool: &SqlitePool, root: &Path) -> Result<usize> {
    if !root.is_dir() {
        return Ok(0);
    }
    let models = catalog::list(pool).await?;
    let mut repaired = 0;
    for model in models {
        let existing = model.capabilities.clone().unwrap_or_default();
        if existing.context_length.is_some()
            && existing.input_modalities.is_some()
            && existing.reasoning.is_some()
        {
            continue;
        }
        let Some(observed) = capabilities_from_splash_store(root, &model.hugging_face_id) else {
            continue;
        };
        let mut merged = existing.clone();
        if merged.context_length.is_none() {
            merged.context_length = observed.context_length;
        }
        if merged.input_modalities.is_none() {
            merged.input_modalities = observed.input_modalities;
        }
        if merged.reasoning.is_none() {
            merged.reasoning = observed.reasoning;
        }
        if merged != existing {
            catalog::set_capabilities(pool, &model.key, &merged).await?;
            repaired += 1;
        }
    }
    Ok(repaired)
}

/// Resolves the model store Splash uses: `FREESIDE_SPLASH_MODELS_DIR`, else
/// `SPLASH_DATA_DIR/models`, else `~/Library/Application Support/Splash/models`.
fn splash_models_root() -> Option<PathBuf> {
    if let Some(value) = env::var_os("FREESIDE_SPLASH_MODELS_DIR") {
        let path = PathBuf::from(value);
        if path.is_absolute() {
            return Some(path);
        }
    }
    if let Some(value) = env::var_os("SPLASH_DATA_DIR") {
        let path = PathBuf::from(value);
        if path.is_absolute() {
            return Some(path.join("models"));
        }
    }
    let home = env::var_os("HOME")?;
    Some(PathBuf::from(home).join("Library/Application Support/Splash/models"))
}

fn capabilities_from_splash_store(
    root: &Path,
    hugging_face_id: &str,
) -> Option<catalog::ModelCapabilities> {
    let record = find_installed_record(root, hugging_face_id)?;
    let capabilities = capabilities_from_record(&record);
    (!capabilities.is_empty()).then_some(capabilities)
}

/// Finds the installed Splash record for a model, preferring records whose
/// reasoning metadata is complete (`off` present) and then the newest one.
fn find_installed_record(root: &Path, hugging_face_id: &str) -> Option<Value> {
    let mut candidates: Vec<(PathBuf, Value)> = Vec::new();
    let mut paths: Vec<PathBuf> = vec![root.join(hugging_face_id).join("model.json")];
    if let Ok(entries) = fs::read_dir(root.join(".resolved")) {
        for entry in entries.flatten() {
            paths.push(entry.path().join("model.json"));
        }
    }
    for path in paths {
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        let Ok(record) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        let Some(model) = record.get("model").and_then(Value::as_str) else {
            continue;
        };
        if model != hugging_face_id {
            continue;
        }
        candidates.push((path, record));
    }
    candidates
        .into_iter()
        .max_by_key(|(path, record)| {
            let complete = record
                .pointer("/reasoning/off")
                .and_then(Value::as_bool)
                .is_some();
            let modified = fs::metadata(path)
                .and_then(|metadata| metadata.modified())
                .unwrap_or(SystemTime::UNIX_EPOCH);
            (complete, modified)
        })
        .map(|(_, record)| record)
}

fn capabilities_from_record(record: &Value) -> catalog::ModelCapabilities {
    let context_length = context_length_from_record(record);
    let input_modalities = input_modalities_from_record(record);
    // Splash's record may come from an older release without `off`; the value
    // decides whether thinking can be turned off, so without it reasoning is
    // left for the next live `/v1/models` observation.
    let reasoning = record
        .get("reasoning")
        .filter(|reasoning| reasoning.get("off").is_some())
        .and_then(map_splash_reasoning);
    catalog::ModelCapabilities {
        context_length,
        input_modalities,
        reasoning,
    }
}

fn context_length_from_record(record: &Value) -> Option<u64> {
    let config_path = record
        .pointer("/files/config.json/path")
        .and_then(Value::as_str)?;
    let text = fs::read_to_string(config_path).ok()?;
    let config: Value = serde_json::from_str(&text).ok()?;
    context_length_from_config(&config)
}

fn context_length_from_config(config: &Value) -> Option<u64> {
    [
        config.pointer("/text_config/max_position_embeddings"),
        config.pointer("/text_config/context_length"),
        config.get("max_position_embeddings"),
        config.get("context_length"),
        config.pointer("/text_config/model_max_length"),
        config.get("model_max_length"),
    ]
    .into_iter()
    .flatten()
    .find_map(Value::as_u64)
    .filter(|value| *value > 0)
}

fn input_modalities_from_record(record: &Value) -> Option<Vec<String>> {
    let vision_format = record.get("vision_format").and_then(Value::as_str)?;
    let vision = vision_format != "none";
    let mut modalities = vec!["text".to_string()];
    if vision {
        modalities.push("image".into());
        modalities.push("file".into());
        if record
            .get("family")
            .and_then(Value::as_str)
            .is_some_and(family_supports_video)
        {
            modalities.push("video".into());
        }
    }
    Some(modalities)
}

/// Mirrors the video capability of Splash's model families (`families.py`);
/// a live `/v1/models` observation replaces it when the model is loaded.
fn family_supports_video(family: &str) -> bool {
    matches!(family, "Muse-Glimmer-1.5-30B")
}

fn memory_sample(upstream: &Value, status: &RuntimeStatus, host: Option<&Value>) -> Option<Value> {
    let current = upstream
        .pointer("/memory_actual/current_bytes")
        .and_then(Value::as_f64);
    let peak = upstream
        .pointer("/memory_actual/peak_bytes")
        .and_then(Value::as_f64);
    let allocated = upstream
        .pointer("/memory_actual/allocated_bytes")
        .and_then(Value::as_f64);
    let kv_active = upstream.pointer("/kv/active_bytes").and_then(Value::as_f64);
    let kv_allocated = upstream
        .pointer("/kv/allocated_bytes")
        .and_then(Value::as_f64);
    let physical = upstream
        .pointer("/memory_plan/device/physical_memory_bytes")
        .and_then(Value::as_f64);
    let recommended = upstream
        .pointer("/memory_plan/device/recommended_max_working_set_bytes")
        .and_then(Value::as_f64);
    let splash_footprint = upstream
        .pointer("/memory_governor/host_telemetry/phys_footprint_bytes")
        .and_then(Value::as_f64);
    // Splash may not expose memory fields; only publish real samples.
    if current.is_none()
        && peak.is_none()
        && allocated.is_none()
        && kv_active.is_none()
        && physical.is_none()
        && recommended.is_none()
        && splash_footprint.is_none()
    {
        return None;
    }
    Some(json!({
        "ts": now_iso(),
        "model": status.current_model.as_ref().map(|model| model.name.clone()),
        "currentBytes": current,
        "peakBytes": peak,
        "allocatedBytes": allocated,
        "kvActiveBytes": kv_active,
        "kvAllocatedBytes": kv_allocated,
        "physicalMemoryBytes": physical,
        "recommendedMaxBytes": recommended,
        "memoryPressure": upstream.get("memory_pressure").and_then(Value::as_str),
        "splashFootprintBytes": splash_footprint,
        "host": host,
    }))
}

/// Parses the same `vm_stat` values as the old Freeside memory sampler.
fn parse_host_memory(text: &str) -> Option<Value> {
    let page_size: u64 = text
        .lines()
        .find_map(|line| line.split("page size of").nth(1))
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|value| value.parse().ok())?;
    let pages = |label: &str| -> Option<u64> {
        let prefix = format!("{label}:");
        text.lines().find_map(|line| {
            if line.starts_with(&prefix) {
                line[prefix.len()..]
                    .trim()
                    .trim_end_matches('.')
                    .parse::<u64>()
                    .ok()
                    .map(|pages| pages * page_size)
            } else {
                None
            }
        })
    };
    Some(json!({
        "pageSizeBytes": page_size,
        "wiredBytes": pages("Pages wired down"),
        "activeBytes": pages("Pages active"),
        "inactiveBytes": pages("Pages inactive"),
        "speculativeBytes": pages("Pages speculative"),
        "compressedBytes": pages("Pages occupied by compressor"),
        "freeBytes": pages("Pages free"),
        "purgeableBytes": pages("Pages purgeable"),
        "anonymousBytes": pages("Anonymous pages"),
        "fileBackedBytes": pages("File-backed pages"),
        "compressedStoredBytes": pages("Pages stored in compressor"),
    }))
}

fn sample_host_memory() -> Option<Value> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    let output = std::process::Command::new("vm_stat").output().ok()?;
    if !output.status.success() {
        return None;
    }
    parse_host_memory(&String::from_utf8_lossy(&output.stdout))
}

fn availability_json(status: &RuntimeStatus, model_key: &str, model_id: &str) -> Value {
    if let Some(download) = status.downloads.get(model_key) {
        let state = download.stage.as_str();
        let mut value = match state {
            "available" => json!({
                "state": "available",
                "localAvailable": true,
            }),
            "failed" => json!({
                "state": "failed",
                "localAvailable": false,
                "error": download.error,
            }),
            "cancelling" => json!({
                "state": "cancelling",
                "localAvailable": false,
            }),
            other => json!({
                "state": other,
                "localAvailable": false,
            }),
        };
        if let Some(progress) = &download.progress {
            value["download"] = progress.clone();
        }
        return value;
    }
    if crate::dependencies::model_available(model_id) {
        json!({
            "state": "available",
            "localAvailable": true,
        })
    } else {
        json!({
            "state": "missing",
            "localAvailable": false,
        })
    }
}

fn spawn_download_reader<R>(
    reader: R,
    manager: Arc<SplashManager>,
    model_key: String,
    recent: Arc<StdMutex<VecDeque<String>>>,
) where
    R: tokio::io::AsyncRead + Unpin + Send + 'static,
{
    tokio::spawn(async move {
        let mut lines = BufReader::new(reader).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let cleaned = line.trim_end();
            if cleaned.is_empty() {
                continue;
            }
            {
                let mut recent = lock(&recent);
                if recent.len() >= 20 {
                    recent.pop_front();
                }
                recent.push_back(cleaned.to_string());
            }
            manager.observe_download_line(&model_key, cleaned);
        }
    });
}

struct ProcessGroupGuard {
    pid: Option<u32>,
    armed: bool,
}

impl ProcessGroupGuard {
    fn new(pid: Option<u32>) -> Self {
        Self { pid, armed: true }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for ProcessGroupGuard {
    fn drop(&mut self) {
        if self.armed {
            signal_process_group(self.pid, libc::SIGKILL);
        }
    }
}

fn signal_process_group(pid: Option<u32>, signal: i32) {
    #[cfg(unix)]
    if let Some(pid) = pid
        .and_then(|pid| i32::try_from(pid).ok())
        .filter(|pid| *pid > 1)
    {
        unsafe {
            libc::kill(-pid, signal);
            libc::kill(pid, signal);
        }
    }
    #[cfg(not(unix))]
    let _ = (pid, signal);
}

/// Terminates a child and its process group with two bounded waits. The guard
/// is also armed while this function runs, so cancelling the future is safe.
async fn terminate_child(child: &mut Child, grace: Duration) -> bool {
    let pid = child.id();
    let mut guard = ProcessGroupGuard::new(pid);
    signal_process_group(pid, libc::SIGCONT);
    signal_process_group(pid, libc::SIGTERM);
    if timeout(grace, child.wait()).await.is_ok() {
        guard.disarm();
        return true;
    }
    signal_process_group(pid, libc::SIGKILL);
    let _ = child.start_kill();
    let exited = timeout(Duration::from_millis(500), child.wait())
        .await
        .is_ok();
    if exited {
        guard.disarm();
    }
    exited
}

pub(crate) async fn wait_for_shutdown(rx: &mut watch::Receiver<bool>) {
    loop {
        if *rx.borrow_and_update() {
            return;
        }
        if rx.changed().await.is_err() {
            return;
        }
    }
}

fn spawn_log_reader<R>(reader: R, logs: Arc<StdMutex<LogBuffer>>)
where
    R: tokio::io::AsyncRead + Unpin + Send + 'static,
{
    tokio::spawn(async move {
        let mut lines = BufReader::new(reader).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let cleaned = line.trim_end();
            if cleaned.is_empty() {
                continue;
            }
            lock(&logs).push(cleaned.to_string());
        }
    });
}

async fn wait_ready(
    child: &mut Child,
    config: &SplashConfig,
    client: &reqwest::Client,
    mut shutdown_rx: watch::Receiver<bool>,
) -> Result<()> {
    let deadline = TokioInstant::now() + config.start_timeout;
    loop {
        if let Some(status) = child.try_wait()? {
            bail!("Splash exited before readiness: {status}");
        }
        let response = tokio::select! {
            response = client
                .get(format!("http://127.0.0.1:{}/ready", config.port))
                .bearer_auth(&config.api_key)
                .timeout(Duration::from_millis(500))
                .send() => response,
            _ = wait_for_shutdown(&mut shutdown_rx) => bail!("Shutdown requested"),
        };
        if let Ok(response) = response
            && response.status().is_success()
        {
            return Ok(());
        }
        if TokioInstant::now() >= deadline {
            bail!("Splash did not become ready in time");
        }
        tokio::select! {
            _ = sleep(Duration::from_millis(200)) => {}
            _ = wait_for_shutdown(&mut shutdown_rx) => bail!("Shutdown requested"),
        }
    }
}

async fn stop_child(inner: &mut Inner, config: &SplashConfig) -> Result<()> {
    inner.current_model = None;
    let Some(mut child) = inner.child.take() else {
        return Ok(());
    };
    if !terminate_child(&mut child, config.shutdown_timeout).await {
        bail!("Splash process did not exit within the shutdown timeout");
    }
    Ok(())
}

type UpstreamStream =
    Pin<Box<dyn Stream<Item = std::result::Result<Bytes, reqwest::Error>> + Send>>;

#[derive(Default)]
struct RequestTimings {
    prefill_tok_per_sec: Option<f64>,
    decode_tok_per_sec: Option<f64>,
}

impl RequestTimings {
    fn capture(&mut self, value: &Value) {
        let Some(timings) = value.get("timings") else {
            return;
        };
        if let Some(rate) = timings
            .get("prompt_per_second")
            .and_then(Value::as_f64)
            .filter(|rate| rate.is_finite())
        {
            self.prefill_tok_per_sec = Some(rate);
        }
        if let Some(rate) = timings
            .get("predicted_per_second")
            .and_then(Value::as_f64)
            .filter(|rate| rate.is_finite())
        {
            self.decode_tok_per_sec = Some(rate);
        }
    }
}

struct RequestObserver {
    manager: Arc<SplashManager>,
    request_id: u64,
    status_code: StatusCode,
    started: Instant,
    streaming: bool,
    first_byte_at: Option<Instant>,
    finished: bool,
    sse_buffer: Vec<u8>,
    json_buffer: Vec<u8>,
    usage: Option<(Option<f64>, Option<f64>)>,
    timings: RequestTimings,
}

fn finite_number(value: &Value) -> Option<f64> {
    value.as_f64().filter(|value| value.is_finite())
}

fn token_count(usage: &Value, primary: &str, fallback: &str) -> Option<f64> {
    [primary, fallback]
        .into_iter()
        .find_map(|key| usage.get(key).and_then(finite_number))
}

fn cached_token_count(usage: &Value) -> Option<f64> {
    [
        usage.pointer("/prompt_tokens_details/cached_tokens"),
        usage.pointer("/input_tokens_details/cached_tokens"),
        usage.get("cache_read_input_tokens"),
    ]
    .into_iter()
    .flatten()
    .find_map(finite_number)
}

fn update_usage(current: &mut Option<(Option<f64>, Option<f64>)>, response: &Value) {
    let Some(usage) = response.get("usage") else {
        return;
    };
    let tokens_in = token_count(usage, "prompt_tokens", "input_tokens");
    let tokens_out = token_count(usage, "completion_tokens", "output_tokens");
    if tokens_in.is_none() && tokens_out.is_none() {
        return;
    }
    let current = current.get_or_insert((None, None));
    // Streaming APIs may send usage fields in separate events. Keep the last
    // known value for each field instead of discarding the other one.
    if let Some(value) = tokens_in {
        current.0 = Some(value);
    }
    if let Some(value) = tokens_out {
        current.1 = Some(value);
    }
}

impl RequestObserver {
    fn push_chunk(&mut self, chunk: &[u8]) {
        let mut mark_decoding = !self.streaming && !chunk.is_empty();
        if self.streaming {
            self.sse_buffer.extend_from_slice(chunk);
            while let Some(position) = self.sse_buffer.iter().position(|byte| *byte == b'\n') {
                let line: Vec<u8> = self.sse_buffer.drain(..=position).collect();
                mark_decoding |= self.process_sse_line(&line);
            }
            if self.sse_buffer.len() > 512 * 1024 {
                self.sse_buffer.clear();
            }
        } else if self.json_buffer.len() < 4 * 1024 * 1024 {
            self.json_buffer.extend_from_slice(chunk);
        }
        if mark_decoding && self.first_byte_at.is_none() {
            let first_byte_at = Instant::now();
            self.first_byte_at = Some(first_byte_at);
            if self.streaming {
                let ttft_ms = first_byte_at.duration_since(self.started).as_secs_f64() * 1000.0;
                self.manager.mark_decoding(self.request_id, ttft_ms);
            }
        }
    }

    fn process_sse_line(&mut self, line: &[u8]) -> bool {
        let text = String::from_utf8_lossy(line);
        let text = text.trim();
        let Some(data) = text.strip_prefix("data:") else {
            return false;
        };
        let data = data.trim();
        if data.is_empty() || data == "[DONE]" {
            return false;
        }
        if let Ok(value) = serde_json::from_str::<Value>(data) {
            let mark_decoding =
                value.get("prompt_progress").is_none() && value.get("usage").is_none();
            self.capture_response(&value);
            return mark_decoding;
        }
        false
    }

    fn capture_active_tokens(&mut self, value: &Value) {
        if let Some(progress) = value.get("prompt_progress") {
            let tokens_in = progress.get("total").and_then(finite_number);
            let cached_tokens = progress.get("cache").and_then(finite_number);
            self.manager
                .update_active_tokens(self.request_id, tokens_in, cached_tokens);
        }
        if let Some(usage) = value.get("usage") {
            let tokens_in = token_count(usage, "prompt_tokens", "input_tokens");
            let cached_tokens = cached_token_count(usage);
            self.manager
                .update_active_tokens(self.request_id, tokens_in, cached_tokens);
        }
    }

    fn capture_response(&mut self, value: &Value) {
        update_usage(&mut self.usage, value);
        self.capture_active_tokens(value);
        self.timings.capture(value);
    }

    fn finish(&mut self, aborted: bool, upstream_error: bool) {
        if self.finished {
            return;
        }
        self.finished = true;
        if self.streaming && !self.sse_buffer.is_empty() {
            let line = std::mem::take(&mut self.sse_buffer);
            self.process_sse_line(&line);
        }
        if !self.streaming
            && !self.json_buffer.is_empty()
            && let Ok(value) = serde_json::from_slice::<Value>(&self.json_buffer)
        {
            self.capture_response(&value);
        }
        let duration_ms = self.started.elapsed().as_secs_f64() * 1000.0;
        let ttft_ms = if self.streaming {
            self.first_byte_at
                .map(|first| first.duration_since(self.started).as_secs_f64() * 1000.0)
        } else {
            None
        };
        // Use only Splash's native timing rates. Proxy TTFT includes queueing
        // and the first body byte, and usage.prompt_tokens includes cached tokens.
        let prefill_tok_per_sec = self.timings.prefill_tok_per_sec;
        let decode_tok_per_sec = self.timings.decode_tok_per_sec;
        let forced = if aborted {
            Some("aborted".to_string())
        } else if upstream_error {
            Some("failed".to_string())
        } else {
            None
        };
        self.manager.finish_request(
            self.request_id,
            self.status_code.as_u16(),
            forced,
            self.usage,
            duration_ms,
            ttft_ms,
            prefill_tok_per_sec,
            decode_tok_per_sec,
        );
    }
}

struct LeaseStream {
    stream: UpstreamStream,
    lease: Option<RequestLease>,
    observer: Option<RequestObserver>,
    shutdown_wait: Option<Pin<Box<dyn Future<Output = ()> + Send>>>,
    ended: bool,
}

impl LeaseStream {
    fn new(
        stream: UpstreamStream,
        lease: RequestLease,
        observer: RequestObserver,
        mut shutdown_rx: watch::Receiver<bool>,
    ) -> Self {
        let shutdown_wait = Box::pin(async move {
            wait_for_shutdown(&mut shutdown_rx).await;
        });
        Self {
            stream,
            lease: Some(lease),
            observer: Some(observer),
            shutdown_wait: Some(shutdown_wait),
            ended: false,
        }
    }

    fn finish(&mut self, aborted: bool, upstream_error: bool) {
        if self.ended {
            return;
        }
        self.ended = true;
        self.lease.take();
        self.shutdown_wait.take();
        if let Some(mut observer) = self.observer.take() {
            observer.finish(aborted, upstream_error);
        }
    }
}

impl Stream for LeaseStream {
    type Item = std::result::Result<Bytes, reqwest::Error>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        if this.ended {
            return Poll::Ready(None);
        }

        let shutdown = match this.shutdown_wait.as_mut() {
            Some(wait) => wait.as_mut().poll(cx).is_ready(),
            None => false,
        };
        if shutdown {
            this.finish(true, false);
            return Poll::Ready(None);
        }

        match this.stream.as_mut().poll_next(cx) {
            Poll::Ready(Some(Ok(bytes))) => {
                if let Some(observer) = this.observer.as_mut() {
                    observer.push_chunk(&bytes);
                }
                Poll::Ready(Some(Ok(bytes)))
            }
            Poll::Ready(Some(Err(error))) => {
                this.finish(false, true);
                Poll::Ready(Some(Err(error)))
            }
            Poll::Ready(None) => {
                this.finish(false, false);
                Poll::Ready(None)
            }
            Poll::Pending => Poll::Pending,
        }
    }
}

impl Drop for LeaseStream {
    fn drop(&mut self) {
        self.finish(true, false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Json, Router, extract::State, routing::post};
    use serde_json::json;
    use sqlx::sqlite::SqlitePoolOptions;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Clone)]
    struct ParallelUpstreamState {
        active: Arc<AtomicUsize>,
        max_active: Arc<AtomicUsize>,
    }

    async fn parallel_completions(State(state): State<ParallelUpstreamState>) -> Json<Value> {
        let current = state.active.fetch_add(1, Ordering::SeqCst) + 1;
        state.max_active.fetch_max(current, Ordering::SeqCst);
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        state.active.fetch_sub(1, Ordering::SeqCst);
        Json(json!({"ok": true}))
    }

    fn empty_runtime_status() -> RuntimeStatus {
        RuntimeStatus {
            phase: "ready".into(),
            shutting_down: false,
            error: None,
            started: Instant::now(),
            proxy_started_at: now_iso(),
            ready_at: None,
            current_model: None,
            last_model: None,
            last_switch_ms: None,
            pid: None,
            active: BTreeMap::new(),
            next_request_id: 0,
            memory_samples: VecDeque::new(),
            upstream: None,
            downloads: BTreeMap::new(),
        }
    }

    #[tokio::test]
    async fn same_model_requests_reach_upstream_in_parallel() {
        let active = Arc::new(AtomicUsize::new(0));
        let max_active = Arc::new(AtomicUsize::new(0));
        let state = ParallelUpstreamState {
            active: active.clone(),
            max_active: max_active.clone(),
        };
        let app = Router::new()
            .route("/v1/chat/completions", post(parallel_completions))
            .with_state(state);
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        crate::db::init(&pool).await.unwrap();
        let stats = Arc::new(crate::stats::Stats::load(pool.clone()).await);
        let manager = Arc::new(SplashManager::new(
            pool,
            SplashConfig {
                command: "unused".into(),
                port,
                api_key: "test-key".into(),
                start_timeout: std::time::Duration::from_secs(1),
                shutdown_timeout: std::time::Duration::from_secs(1),
                request_timeout: std::time::Duration::from_secs(5),
                queue_timeout: std::time::Duration::from_secs(1),
                download_timeout: std::time::Duration::from_secs(5),
                max_concurrent_requests: 4,
                max_queued_requests: 32,
            },
            stats,
        ));
        let model = catalog::Model {
            key: "model-1".into(),
            hugging_face_id: "org/model".into(),
            name: "Model".into(),
        };
        {
            let mut inner = manager.inner.lock().await;
            inner.current_model = Some(model.key.clone());
        }
        {
            let mut status = lock(&manager.status);
            status.phase = "ready".into();
            status.current_model = Some(model.clone());
        }

        let body = br#"{"model":"model-1"}"#.to_vec();
        let responses = tokio::time::timeout(std::time::Duration::from_secs(3), async {
            tokio::join!(
                manager.forward_request(
                    model.clone(),
                    body.clone(),
                    "/v1/chat/completions".into(),
                    false,
                ),
                manager.forward_request(
                    model.clone(),
                    body.clone(),
                    "/v1/chat/completions".into(),
                    false,
                ),
            )
        })
        .await;
        server.abort();
        let (first, second) = responses.expect("parallel requests did not both reach upstream");
        let first = first.unwrap();
        let second = second.unwrap();
        drop(first);
        drop(second);
        assert_eq!(max_active.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn queue_wait_guard_enforces_limit() {
        let queue = Arc::new(RequestQueue {
            max_waiting: 1,
            waiting: StdMutex::new(0),
        });
        let _first = QueueWaitGuard::new(queue.clone()).unwrap();
        assert!(QueueWaitGuard::new(queue).is_err());
    }

    #[tokio::test]
    async fn shutdown_wait_observes_signal() {
        let (tx, rx) = watch::channel(false);
        let wait = tokio::spawn(async move {
            let mut rx = rx;
            wait_for_shutdown(&mut rx).await;
        });
        tx.send(true).unwrap();
        tokio::time::timeout(Duration::from_secs(1), wait)
            .await
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn stream_observer_updates_status_and_token_metrics() {
        let pool = repair_pool().await;
        let stats = Arc::new(crate::stats::Stats::load(pool.clone()).await);
        let manager = Arc::new(SplashManager::new(
            pool,
            SplashConfig {
                command: "unused".into(),
                port: 18001,
                api_key: "test-key".into(),
                start_timeout: std::time::Duration::from_secs(1),
                shutdown_timeout: std::time::Duration::from_secs(1),
                request_timeout: std::time::Duration::from_secs(5),
                queue_timeout: std::time::Duration::from_secs(1),
                download_timeout: std::time::Duration::from_secs(5),
                max_concurrent_requests: 4,
                max_queued_requests: 32,
            },
            stats,
        ));
        let model = catalog::Model {
            key: "model-1".into(),
            hugging_face_id: "org/model".into(),
            name: "Model".into(),
        };
        let (id, started) = manager
            .begin_request(&model, "/v1/chat/completions".into(), true)
            .unwrap();
        lock(&manager.status).active.get_mut(&id).unwrap().acquired = true;
        let mut observer = RequestObserver {
            manager: manager.clone(),
            request_id: id,
            status_code: StatusCode::OK,
            started,
            streaming: true,
            first_byte_at: None,
            finished: false,
            sse_buffer: Vec::new(),
            json_buffer: Vec::new(),
            usage: None,
            timings: RequestTimings::default(),
        };

        observer.push_chunk(
            b"data: {\"prompt_progress\":{\"total\":120,\"cache\":30,\"processed\":60}}\n",
        );

        let snapshot = manager.status_snapshot("session").await;
        let request = &snapshot["proxy"]["active"][0];
        assert_eq!(request["prefillStage"], "prefilling");
        assert!(request["ttftMs"].is_null());
        assert_eq!(request["tokensIn"], 120);
        assert_eq!(request["cachedTokens"], 30);

        observer.push_chunk(b"data: {\"choices\":[]}\n");
        let snapshot = manager.status_snapshot("session").await;
        let request = &snapshot["proxy"]["active"][0];
        assert_eq!(request["prefillStage"], "decoding");
        assert!(request["ttftMs"].is_number());

        observer.push_chunk(
            b"data: {\"usage\":{\"prompt_tokens\":120,\"completion_tokens\":20,\"prompt_tokens_details\":{\"cached_tokens\":45}}}\n",
        );
        let snapshot = manager.status_snapshot("session").await;
        let request = &snapshot["proxy"]["active"][0];
        assert_eq!(request["tokensIn"], 120);
        assert_eq!(request["cachedTokens"], 45);
    }

    #[test]
    fn captures_native_prefill_and_decode_rates() {
        let mut timings = RequestTimings::default();
        timings.capture(&json!({
            "usage": {
                "prompt_tokens": 1000,
                "completion_tokens": 20
            },
            "timings": {
                "prompt_n": 100,
                "prompt_ms": 1000,
                "prompt_per_second": 100.0,
                "cache_n": 900,
                "predicted_per_second": 40.0
            }
        }));
        assert_eq!(timings.prefill_tok_per_sec, Some(100.0));
        assert_eq!(timings.decode_tok_per_sec, Some(40.0));
    }

    #[test]
    fn captures_usage_aliases_and_partial_stream_events() {
        let mut usage = None;
        update_usage(
            &mut usage,
            &json!({"usage": {
                "prompt_tokens": null,
                "input_tokens": 120,
                "completion_tokens": null,
                "output_tokens": 8
            }}),
        );
        assert_eq!(usage, Some((Some(120.0), Some(8.0))));

        update_usage(&mut usage, &json!({"usage": {"completion_tokens": 12}}));
        assert_eq!(usage, Some((Some(120.0), Some(12.0))));

        update_usage(
            &mut usage,
            &json!({"usage": {"prompt_tokens": 140, "input_tokens": 130}}),
        );
        assert_eq!(usage, Some((Some(140.0), Some(12.0))));
    }

    #[test]
    fn parses_host_memory_like_old_sampler() {
        let text = "Mach Virtual Memory Statistics: (page size of 4096 bytes)\n\
                    Pages wired down: 10.\n\
                    Pages active: 20.\n\
                    Pages inactive: 30.\n\
                    Pages speculative: 40.\n\
                    Pages occupied by compressor: 50.\n\
                    Pages free: 60.\n\
                    Pages purgeable: 70.\n\
                    Anonymous pages: 80.\n\
                    File-backed pages: 90.\n\
                    Pages stored in compressor: 100.\n";
        let host = parse_host_memory(text).unwrap();
        assert_eq!(host["pageSizeBytes"], 4096);
        assert_eq!(host["wiredBytes"], 40_960);
        assert_eq!(host["speculativeBytes"], 163_840);
        assert_eq!(host["freeBytes"], 245_760);
        assert_eq!(host["fileBackedBytes"], 368_640);
        assert_eq!(host["compressedStoredBytes"], 409_600);
    }

    #[test]
    fn memory_sample_carries_old_host_fields() {
        let status = empty_runtime_status();
        let upstream = json!({
            "memory_actual": {
                "current_bytes": 8e9,
                "peak_bytes": 9e9,
                "allocated_bytes": 8.5e9
            },
            "kv": {"active_bytes": 6e9, "allocated_bytes": 6e9},
            "memory_plan": {"device": {
                "physical_memory_bytes": 64e9,
                "recommended_max_working_set_bytes": 60e9
            }},
            "memory_governor": {"host_telemetry": {"phys_footprint_bytes": 8e9}},
            "memory_pressure": "normal"
        });
        let host = json!({"freeBytes": 10e9, "fileBackedBytes": 8e9});
        let sample = memory_sample(&upstream, &status, Some(&host)).unwrap();
        assert_eq!(sample["allocatedBytes"], 8.5e9);
        assert_eq!(sample["recommendedMaxBytes"], 60e9);
        assert_eq!(sample["splashFootprintBytes"], 8e9);
        assert_eq!(sample["host"]["freeBytes"], 10e9);
        assert_eq!(sample["host"]["fileBackedBytes"], 8e9);
    }

    #[test]
    fn maps_splash_model_metadata_to_openrouter_shape() {
        let response = json!({
            "object": "list",
            "data": [{
                "id": "model-1",
                "object": "model",
                "context_length": 131072,
                "input_modalities": ["text", "image", "pdf", "video"],
                "reasoning": {
                    "thinks": true,
                    "efforts": ["low", "medium", "high"],
                    "default": "medium",
                    "off": true
                }
            }]
        });
        let (key, capabilities) = map_splash_models(&response, Some("model-1")).unwrap();
        assert_eq!(key, "model-1");
        assert_eq!(capabilities.context_length, Some(131072));
        assert_eq!(
            capabilities.input_modalities,
            Some(vec![
                "text".to_string(),
                "image".into(),
                "file".into(),
                "video".into()
            ])
        );
        let reasoning = capabilities.reasoning.unwrap();
        assert!(reasoning.default_enabled);
        assert!(!reasoning.mandatory);
        assert_eq!(
            reasoning.supported_efforts,
            vec!["none", "low", "medium", "high"]
        );
        assert_eq!(reasoning.default_effort.as_deref(), Some("medium"));
    }

    #[test]
    fn maps_no_reasoning_and_mandatory_reasoning() {
        let none = json!({
            "context_length": 32768,
            "input_modalities": ["text"],
            "reasoning": {"thinks": null, "efforts": [], "default": null, "off": false}
        });
        let capabilities = map_splash_capabilities(&none);
        assert!(capabilities.reasoning.is_none());
        assert_eq!(capabilities.input_modalities, Some(vec!["text".into()]));

        let mandatory = json!({
            "context_length": 8192,
            "input_modalities": ["text"],
            "reasoning": {
                "thinks": true,
                "efforts": ["high"],
                "default": "high",
                "off": false
            }
        });
        let reasoning = map_splash_capabilities(&mandatory).reasoning.unwrap();
        assert!(reasoning.mandatory);
        assert!(reasoning.default_enabled);
        assert_eq!(reasoning.supported_efforts, vec!["high"]);
        assert_eq!(reasoning.default_effort.as_deref(), Some("high"));
    }

    async fn repair_pool() -> sqlx::SqlitePool {
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        crate::db::init(&pool).await.unwrap();
        pool
    }

    fn model_input(hugging_face_id: &str, name: &str) -> catalog::ModelInput {
        catalog::ModelInput {
            id: None,
            hugging_face_id: hugging_face_id.into(),
            name: name.into(),
            generation_defaults: None,
            lora: None,
            max_completion_tokens: None,
            active: None,
        }
    }

    #[tokio::test]
    async fn repair_fills_missing_capabilities_from_splash_store() {
        let root = tempfile::tempdir().unwrap();
        let config = root.path().join("config.json");
        fs::write(
            &config,
            json!({"text_config": {"max_position_embeddings": 262144}}).to_string(),
        )
        .unwrap();
        let resolved = root.path().join(".resolved").join("install-1");
        fs::create_dir_all(&resolved).unwrap();
        fs::write(
            resolved.join("model.json"),
            json!({
                "model": "org/model-GGUF:Q4",
                "family": "Qwen3.8-27B",
                "vision_format": "gguf",
                "reasoning": {
                    "thinks": true,
                    "efforts": ["low", "medium", "high"],
                    "default": "medium",
                    "off": true
                },
                "files": {"config.json": {"path": config}}
            })
            .to_string(),
        )
        .unwrap();

        let pool = repair_pool().await;
        let missing = catalog::add(&pool, model_input("org/model-GGUF:Q4", "Missing"), true)
            .await
            .unwrap();
        let mut partial_input = model_input("org/model-GGUF:Q4", "Partial");
        partial_input.id = Some("partial-model".into());
        partial_input.max_completion_tokens = Some(8192);
        let partial = catalog::add(&pool, partial_input, false).await.unwrap();
        catalog::set_capabilities(
            &pool,
            &partial.key,
            &catalog::ModelCapabilities {
                context_length: Some(1024),
                input_modalities: None,
                reasoning: None,
            },
        )
        .await
        .unwrap();
        let unavailable = catalog::add(&pool, model_input("org/other", "Other"), false)
            .await
            .unwrap();

        let repaired = repair_missing_capabilities_in(&pool, root.path())
            .await
            .unwrap();
        assert_eq!(repaired, 2);

        let fixed = catalog::get(&pool, &missing.key).await.unwrap().unwrap();
        let capabilities = fixed.capabilities.unwrap();
        assert_eq!(capabilities.context_length, Some(262144));
        assert_eq!(
            capabilities.input_modalities,
            Some(vec!["text".into(), "image".into(), "file".into()])
        );
        let reasoning = capabilities.reasoning.unwrap();
        assert!(reasoning.default_enabled);
        assert!(!reasoning.mandatory);
        assert_eq!(
            reasoning.supported_efforts,
            vec!["none", "low", "medium", "high"]
        );
        assert_eq!(reasoning.default_effort.as_deref(), Some("medium"));

        let merged = catalog::get(&pool, &partial.key).await.unwrap().unwrap();
        let capabilities = merged.capabilities.unwrap();
        assert_eq!(capabilities.context_length, Some(1024));
        assert!(capabilities.input_modalities.is_some());
        assert!(capabilities.reasoning.is_some());
        assert_eq!(merged.max_completion_tokens, Some(8192));

        let untouched = catalog::get(&pool, &unavailable.key)
            .await
            .unwrap()
            .unwrap();
        assert!(untouched.capabilities.is_none());
    }

    #[tokio::test]
    async fn repair_prefers_complete_record_and_maps_modalities() {
        let root = tempfile::tempdir().unwrap();
        let config = root.path().join("config.json");
        fs::write(
            &config,
            json!({"max_position_embeddings": 32768}).to_string(),
        )
        .unwrap();
        for (dir, record) in [
            (
                "old",
                json!({
                    "model": "org/vision",
                    "family": "Muse-Glimmer-1.5-30B",
                    "vision_format": "gguf",
                    "reasoning": {"thinks": true, "efforts": ["high"], "default": "high"},
                    "files": {"config.json": {"path": config}}
                }),
            ),
            (
                "new",
                json!({
                    "model": "org/vision",
                    "family": "Muse-Glimmer-1.5-30B",
                    "vision_format": "gguf",
                    "reasoning": {
                        "thinks": true,
                        "efforts": ["high"],
                        "default": "high",
                        "off": true
                    },
                    "files": {"config.json": {"path": config}}
                }),
            ),
            (
                "text",
                json!({
                    "model": "org/text",
                    "family": "Qwen4-35B-A3B",
                    "vision_format": "none",
                    "files": {"config.json": {"path": config}}
                }),
            ),
        ] {
            let dir = root.path().join(".resolved").join(dir);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("model.json"), record.to_string()).unwrap();
        }

        let vision = capabilities_from_splash_store(root.path(), "org/vision").unwrap();
        assert_eq!(
            vision.input_modalities,
            Some(vec![
                "text".into(),
                "image".into(),
                "file".into(),
                "video".into()
            ])
        );
        assert!(
            vision
                .reasoning
                .is_some_and(|reasoning| !reasoning.mandatory)
        );

        let text = capabilities_from_splash_store(root.path(), "org/text").unwrap();
        assert_eq!(text.input_modalities, Some(vec!["text".into()]));
        assert_eq!(text.context_length, Some(32768));
        assert!(text.reasoning.is_none());
    }

    #[test]
    fn prefers_loaded_model_entry() {
        let response = json!({
            "data": [
                {"id": "other", "context_length": 1024},
                {"id": "model-2", "context_length": 2048}
            ]
        });
        let (key, capabilities) = map_splash_models(&response, Some("model-2")).unwrap();
        assert_eq!(key, "model-2");
        assert_eq!(capabilities.context_length, Some(2048));

        let upstream_only = json!({
            "data": [{"id": "org/model-GGUF:Q4", "context_length": 4096}]
        });
        let (key, capabilities) = map_splash_models(&upstream_only, Some("model-3")).unwrap();
        assert_eq!(key, "model-3");
        assert_eq!(capabilities.context_length, Some(4096));
    }
}
