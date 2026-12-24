use serde_json::{Value, json};
use std::net::TcpListener as StdTcpListener;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use tempfile::TempDir;

struct TestServer {
    child: Child,
    base: String,
    wg_base: Option<String>,
    _dir: TempDir,
    client: reqwest::Client,
}

fn free_port() -> u16 {
    let l = StdTcpListener::bind("127.0.0.1:0").unwrap();
    l.local_addr().unwrap().port()
}

fn fake_splash_path() -> String {
    let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("test/fake-splash.mjs");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = std::fs::metadata(&p).unwrap().permissions();
        perms.set_mode(0o755);
        let _ = std::fs::set_permissions(&p, perms);
    }
    p.to_string_lossy().into_owned()
}

struct Options {
    models: Value,
    max_body_bytes: Option<String>,
    default_model: Option<String>,
    wireguard: Option<Value>,
    drain_wait_seconds: Option<f64>,
    splash_api_key: Option<String>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            models: json!([
                {"name": "Model-A", "id": "owner/Model-A", "aliases": ["a", "A Alias"]},
                {"name": "Model-B", "id": "owner/Model-B", "aliases": ["b"]}
            ]),
            max_body_bytes: Some("1M".into()),
            default_model: Some("Model-A".into()),
            wireguard: None,
            drain_wait_seconds: Some(5.0),
            splash_api_key: None,
        }
    }
}

impl TestServer {
    async fn start(opts: Options) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let listen_port = free_port();
        let splash_port = free_port();
        let wg_port = free_port();
        let mut splash = json!({
            "command": fake_splash_path(),
            "port": splash_port,
            "logFile": dir.path().join("freeside.log").to_string_lossy(),
            "stateFile": dir.path().join("state.json").to_string_lossy(),
            "startTimeoutMinutes": 1,
            "shutdownTimeoutSeconds": 2,
            "drainWaitSeconds": opts.drain_wait_seconds.unwrap_or(5.0),
        });
        if let Some(key) = &opts.splash_api_key {
            splash["apiKey"] = json!(key);
        }
        let mut wireguard = opts.wireguard.unwrap_or_else(|| json!({"enabled": false}));
        if wireguard.get("enabled").and_then(|v| v.as_bool()) == Some(true) {
            wireguard["bind"] = json!("127.0.0.1");
            wireguard["port"] = json!(wg_port);
        }
        let mut cfg = json!({
            "listen": {"host": "127.0.0.1", "port": listen_port},
            "wireguard": wireguard,
            "splash": splash,
            "models": opts.models,
        });
        if let Some(m) = &opts.max_body_bytes {
            cfg["maxBodyBytes"] = json!(m);
        }
        if let Some(d) = &opts.default_model {
            cfg["defaultModel"] = json!(d);
        }
        let cfg_path = dir.path().join("config.json");
        std::fs::write(&cfg_path, serde_json::to_vec_pretty(&cfg).unwrap()).unwrap();
        let child = Command::new(env!("CARGO_BIN_EXE_freeside"))
            .arg("--config")
            .arg(&cfg_path)
            .arg("serve")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .build()
            .unwrap();
        let base = format!("http://127.0.0.1:{listen_port}");
        let wg_enabled = cfg["wireguard"]["enabled"].as_bool().unwrap_or(false);
        let wg_base = wg_enabled.then(|| format!("http://127.0.0.1:{wg_port}"));
        let srv = Self {
            child,
            base,
            wg_base,
            _dir: dir,
            client,
        };
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Ok(r) = srv.client.get(format!("{}/health", srv.base)).send().await
                && r.status().is_success()
            {
                break;
            }
            if Instant::now() > deadline {
                panic!("freeside did not start");
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        srv
    }

    fn client(&self) -> &reqwest::Client {
        &self.client
    }

    async fn chat(&self, model: &str, extra: Value) -> reqwest::Response {
        let mut body = json!({
            "model": model,
            "messages": [{"role": "user", "content": "Hallo"}]
        });
        if let (Some(dst), Some(src)) = (body.as_object_mut(), extra.as_object()) {
            for (k, v) in src {
                dst.insert(k.clone(), v.clone());
            }
        }
        self.client
            .post(format!("{}/v1/chat/completions", self.base))
            .json(&body)
            .send()
            .await
            .unwrap()
    }

    async fn switch(&self, model: &str) -> reqwest::Response {
        self.client
            .post(format!("{}/v1/proxy/switch", self.base))
            .json(&json!({"model": model}))
            .send()
            .await
            .unwrap()
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        let pid = self.child.id() as i32;
        unsafe {
            libc::kill(pid, libc::SIGTERM);
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match self.child.try_wait() {
                Ok(Some(_)) => break,
                _ => {
                    if Instant::now() > deadline {
                        let _ = self.child.kill();
                        let _ = self.child.wait();
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
        }
    }
}

#[tokio::test]
async fn models_aliases_and_model_rewriting() {
    let srv = TestServer::start(Options::default()).await;
    let res = srv
        .client()
        .get(format!("{}/v1/models", srv.base))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let body: Value = res.json().await.unwrap();
    let data = body["data"].as_array().unwrap();
    assert_eq!(data.len(), 2);
    assert_eq!(data[0]["id"], "Model-A");
    assert_eq!(data[0]["aliases"][0], "a");
    assert_eq!(data[0]["state"], "not_loaded");

    let res = srv.chat("a", json!({})).await;
    assert_eq!(res.status(), 200);
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["model"], "a");
    assert_eq!(body["content"], "hello from owner/Model-A");
    assert_eq!(body["usage"]["prompt_tokens"], 100);
    assert_eq!(body["usage"]["completion_tokens"], 5);

    // Alias with a space: the request body is rewritten to the real ID,
    // and the response is rewritten back to the client name.
    let res = srv.chat("A Alias", json!({})).await;
    assert_eq!(res.status(), 200);
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["model"], "A Alias");
    assert_eq!(body["servedModel"], "owner/Model-A");

    let res = srv.chat("nope", json!({})).await;
    assert_eq!(res.status(), 404);
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["error"]["code"], "model_not_found");

    let res = srv
        .client()
        .get(format!("{}/v1/does-not-exist", srv.base))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 404);
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["error"]["code"], "not_found");

    let res = srv
        .client()
        .get(format!("{}/status?format=json", srv.base))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let status: Value = res.json().await.unwrap();
    assert_eq!(status["proxy"]["phase"], "ready");
    assert_eq!(status["proxy"]["currentModel"], "Model-A");
    assert_eq!(status["models"][0]["state"], "ready");
    assert_eq!(status["models"][0]["active"], true);
    assert_eq!(status["proxy"]["activeRequests"], 0);
}

#[tokio::test]
async fn switch_and_streaming() {
    let srv = TestServer::start(Options::default()).await;
    let res = srv.chat("a", json!({})).await;
    assert_eq!(res.status(), 200);

    let res = srv.switch("b").await;
    assert_eq!(res.status(), 200);
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["model"], "Model-B");
    assert_eq!(body["previousModel"], "Model-A");

    // Switching to the already loaded model is a no-op.
    let res = srv.switch("b").await;
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["previousModel"], "Model-B");

    let res = srv.chat("Model-B", json!({"stream": true})).await;
    assert_eq!(res.status(), 200);
    assert!(
        res.headers()
            .get("content-type")
            .unwrap()
            .to_str()
            .unwrap()
            .contains("text/event-stream")
    );
    let text = res.text().await.unwrap();
    assert!(text.contains("\"model\":\"Model-B\""));
    assert!(text.contains("data: [DONE]"));

    // Streaming with an alias: response model name is rewritten.
    let res = srv.chat("b", json!({"stream": true})).await;
    let text = res.text().await.unwrap();
    assert!(text.contains("\"model\":\"b\""));
    assert!(!text.contains("owner/Model-B"));

    tokio::time::sleep(Duration::from_millis(200)).await;
    let res = srv
        .client()
        .get(format!("{}/v1/proxy/stats?range=all", srv.base))
        .send()
        .await
        .unwrap();
    let stats: Value = res.json().await.unwrap();
    assert!(stats["session"]["totals"]["succeeded"].as_u64().unwrap() >= 3);
}

#[tokio::test]
async fn drain_waits_for_running_request() {
    let srv = TestServer::start(Options::default()).await;
    let base = srv.base.clone();
    let client = srv.client().clone();
    let slow = tokio::spawn(async move {
        let res = client
            .post(format!("{base}/v1/chat/completions"))
            .json(&json!({
                "model": "a",
                "messages": [],
                "fakeDelayMs": 400
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 200);
        res.json::<Value>().await.unwrap()
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    let started = Instant::now();
    let res = srv.switch("b").await;
    assert_eq!(res.status(), 200);
    let elapsed = started.elapsed();
    assert!(
        elapsed >= Duration::from_millis(200),
        "switch dauerte nur {elapsed:?}"
    );
    let slow_body = slow.await.unwrap();
    assert_eq!(slow_body["model"], "a");
    let res = srv
        .client()
        .get(format!("{}/ready", srv.base))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let ready: Value = res.json().await.unwrap();
    assert_eq!(ready["model"], "Model-B");
}

#[tokio::test]
async fn failed_start_returns_engine_failed_and_recovers() {
    let opts = Options {
        models: json!([
            {"name": "Bad", "id": "owner/Bad", "args": ["--fake-fail-start"]},
            {"name": "Good", "id": "owner/Good"}
        ]),
        default_model: Some("Good".into()),
        ..Default::default()
    };
    let srv = TestServer::start(opts).await;
    let res = srv.chat("Bad", json!({})).await;
    assert_eq!(res.status(), 503);
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["error"]["code"], "engine_failed");

    let res = srv.chat("Good", json!({})).await;
    assert_eq!(res.status(), 200);
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["content"], "hello from owner/Good");
}

#[tokio::test]
async fn body_too_large() {
    let opts = Options {
        max_body_bytes: Some("64".into()),
        ..Default::default()
    };
    let srv = TestServer::start(opts).await;
    let res = srv.chat("a", json!({"pad": "x".repeat(200)})).await;
    assert_eq!(res.status(), 413);
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["error"]["code"], "request_too_large");
}

#[tokio::test]
async fn wireguard_allowlist_denies_unlisted_sources() {
    let opts = Options {
        wireguard: Some(json!({
            "enabled": true,
            "allowedCidrs": ["10.77.0.0/24"]
        })),
        ..Default::default()
    };
    let srv = TestServer::start(opts).await;
    let wg = srv.wg_base.clone().unwrap();
    let res = srv
        .client()
        .get(format!("{wg}/health"))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 403);
    let res = srv
        .client()
        .get(format!("{}/health", srv.base))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
}

#[tokio::test]
async fn wireguard_allowlist_allows_listed_source() {
    let opts = Options {
        wireguard: Some(json!({
            "enabled": true,
            "allowedCidrs": ["127.0.0.0/8"]
        })),
        ..Default::default()
    };
    let srv = TestServer::start(opts).await;
    let wg = srv.wg_base.clone().unwrap();
    let res = srv
        .client()
        .get(format!("{wg}/health"))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let res = srv
        .client()
        .get(format!("{wg}/v1/models"))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
}

#[tokio::test]
async fn status_html_and_icon() {
    let srv = TestServer::start(Options::default()).await;
    let res = srv
        .client()
        .get(format!("{}/status", srv.base))
        .header("accept", "text/html")
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    assert!(res.text().await.unwrap().contains("Freeside"));
    let res = srv
        .client()
        .get(format!("{}/favicon.svg", srv.base))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    assert!(res.text().await.unwrap().contains("<svg"));
}

#[tokio::test]
async fn client_auth_headers_are_stripped_and_internal_key_is_used() {
    let opts = Options {
        splash_api_key: Some("internal-secret".into()),
        ..Default::default()
    };
    let srv = TestServer::start(opts).await;
    let res = srv
        .client()
        .post(format!("{}/v1/chat/completions", srv.base))
        .header("authorization", "Bearer client-key")
        .header("x-api-key", "client-x-key")
        .json(&json!({"model": "a", "messages": []}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["receivedAuth"], "Bearer internal-secret");
    assert!(body["receivedApiKey"].is_null());
}

#[tokio::test]
async fn client_auth_headers_are_never_forwarded_without_internal_key() {
    let srv = TestServer::start(Options::default()).await;
    let res = srv
        .client()
        .post(format!("{}/v1/chat/completions", srv.base))
        .header("authorization", "Bearer client-key")
        .header("x-api-key", "client-x-key")
        .json(&json!({"model": "a", "messages": []}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let body: Value = res.json().await.unwrap();
    assert!(body["receivedAuth"].is_null());
    assert!(body["receivedApiKey"].is_null());
}
