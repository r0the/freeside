use serde_json::{Value, json};
use std::net::TcpListener as StdTcpListener;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use tempfile::TempDir;

struct TestServer {
    child: Child,
    base: String,
    wg_base: Option<String>,
    event_log: Option<std::path::PathBuf>,
    _dir: TempDir,
    client: reqwest::Client,
}

fn free_port() -> u16 {
    let l = StdTcpListener::bind("127.0.0.1:0").unwrap();
    l.local_addr().unwrap().port()
}

struct Options {
    models: Value,
    max_body_bytes: Option<String>,
    default_model: Option<String>,
    wireguard: Option<Value>,
    drain_wait_seconds: Option<f64>,
    shutdown_grace_seconds: Option<f64>,
    splash_api_key: Option<String>,
    default_args: Vec<String>,
    record_headers: bool,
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
            shutdown_grace_seconds: None,
            splash_api_key: None,
            default_args: Vec::new(),
            record_headers: false,
        }
    }
}

static START_LOCK: std::sync::OnceLock<tokio::sync::Mutex<()>> = std::sync::OnceLock::new();

impl TestServer {
    async fn start(opts: Options) -> Self {
        // Serialize port allocation and startup so parallel tests cannot pick
        // the same ephemeral ports between picking and binding them.
        let _start_guard = START_LOCK
            .get_or_init(|| tokio::sync::Mutex::new(()))
            .lock()
            .await;
        let dir = tempfile::tempdir().unwrap();
        let listen_port = free_port();
        let splash_port = free_port();
        let wg_port = free_port();
        let mut splash = json!({
            "command": env!("CARGO_BIN_EXE_fake_splash"),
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
        let event_log_path = opts
            .record_headers
            .then_some(dir.path().join("splash-events.jsonl"));
        let mut default_args = opts.default_args;
        if let Some(path) = &event_log_path {
            default_args.push("--fake-event-log".into());
            default_args.push(path.to_string_lossy().into_owned());
            default_args.push("--fake-record-headers".into());
        }
        if !default_args.is_empty() {
            splash["defaultArgs"] = json!(default_args);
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
        if let Some(grace) = opts.shutdown_grace_seconds {
            cfg["shutdown"] = json!({"graceSeconds": grace});
        }
        let cfg_path = dir.path().join("config.json");
        std::fs::write(&cfg_path, serde_json::to_vec_pretty(&cfg).unwrap()).unwrap();
        let runtime_dir = dir.path().join("splash-runtime");
        std::fs::create_dir_all(&runtime_dir).unwrap();
        let child = Command::new(env!("CARGO_BIN_EXE_freeside"))
            .arg("--config")
            .arg(&cfg_path)
            .arg("serve")
            .env("FREESIDE_SPLASH_RUNTIME_DIR", &runtime_dir)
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
        let wg_base = wg_enabled.then_some(format!("http://127.0.0.1:{wg_port}"));
        let srv = Self {
            child,
            base,
            wg_base,
            event_log: event_log_path,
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

    fn recorded_requests(&self) -> Vec<Value> {
        let path = self.event_log.as_ref().expect("header recording disabled");
        std::fs::read_to_string(path)
            .unwrap_or_default()
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .filter(|event| event["event"] == "request_headers")
            .collect()
    }

    fn recorded_request(&self, method: &str, path: &str) -> Value {
        self.recorded_requests()
            .into_iter()
            .find(|event| event["method"] == method && event["path"] == path)
            .unwrap_or_else(|| panic!("no recorded {method} {path} request"))
    }

    fn child_pid(&self) -> u32 {
        self.child.id()
    }

    fn state_file(&self) -> std::path::PathBuf {
        self._dir.path().join("state.json")
    }

    fn signal_stop(&self) {
        unsafe {
            libc::kill(self.child.id() as i32, libc::SIGTERM);
        }
    }

    async fn wait_exit(&mut self, timeout: Duration) -> Option<std::process::ExitStatus> {
        let deadline = Instant::now() + timeout;
        loop {
            match self.child.try_wait() {
                Ok(Some(status)) => return Some(status),
                Ok(None) => {}
                Err(_) => return None,
            }
            if Instant::now() >= deadline {
                return None;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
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
            .header("x-freeside-action", "switch")
            .json(&json!({"model": model}))
            .send()
            .await
            .unwrap()
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(Some(_))) {
            return;
        }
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

fn process_alive(pid: i32) -> bool {
    if pid <= 1 {
        return false;
    }
    unsafe {
        if libc::kill(pid, 0) == 0 {
            return true;
        }
    }
    std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

fn spool_files_for_pid(pid: u32) -> Vec<std::path::PathBuf> {
    let prefix = format!("freeside-body-p{pid}-");
    std::fs::read_dir(std::env::temp_dir())
        .map(|entries| {
            entries
                .flatten()
                .filter(|entry| entry.file_name().to_string_lossy().starts_with(&prefix))
                .map(|entry| entry.path())
                .collect()
        })
        .unwrap_or_default()
}

async fn wait_process_dead(pid: i32) {
    let deadline = Instant::now() + Duration::from_secs(3);
    while process_alive(pid) && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(!process_alive(pid), "Splash process {pid} is still alive");
}

fn recorded_header_values(event: &Value, name: &str) -> Vec<String> {
    event["headers"][name]
        .as_array()
        .map(|values| {
            values
                .iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

fn recorded_header_names(event: &Value) -> Vec<String> {
    let mut names: Vec<String> = event["headers"]
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect();
    names.sort();
    names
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

    // Control routes reject requests without the action header.
    let res = srv
        .client()
        .post(format!("{}/v1/proxy/switch", srv.base))
        .json(&json!({"model": "b"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 403);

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
    assert!(stats["session"]["totals"]["requests"].as_u64().unwrap() >= 3);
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
async fn failed_missing_model_is_cleared_and_no_model_request_uses_default() {
    let cache = tempfile::tempdir().unwrap();
    std::fs::write(cache.path().join("owner_Model_A.ready"), b"ready\n").unwrap();
    let srv = TestServer::start(Options {
        default_args: vec![
            "--fake-cache-dir".into(),
            cache.path().to_string_lossy().into_owned(),
        ],
        ..Options::default()
    })
    .await;

    let res = srv.chat("Model-B", json!({})).await;
    assert_eq!(res.status(), 409);

    let status: Value = srv
        .client()
        .get(format!("{}/status?format=json", srv.base))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(status["proxy"]["currentModel"].is_null());
    assert!(status["proxy"]["model"].is_null());
    let model_b = status["proxy"]["models"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["name"] == "Model-B")
        .unwrap();
    assert_eq!(model_b["current"], false);
    assert_eq!(model_b["state"], "not_loaded");

    // A request without `model` falls back to the default model, not the
    // previously failed one.
    let res = srv
        .client()
        .post(format!("{}/v1/chat/completions", srv.base))
        .json(&json!({"messages": [{"role": "user", "content": "hi"}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["content"], "hello from owner/Model-A");
}

#[tokio::test]
async fn crash_is_detected_and_next_request_restarts_model() {
    let srv = TestServer::start(Options::default()).await;
    let res = srv.chat("a", json!({})).await;
    assert_eq!(res.status(), 200);
    let body: Value = res.json().await.unwrap();
    let pid = body["pid"].as_i64().unwrap() as i32;

    unsafe {
        libc::kill(pid, libc::SIGKILL);
    }
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let status: Value = srv
            .client()
            .get(format!("{}/status?format=json", srv.base))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        if status["proxy"]["phase"] == "failed" {
            assert!(status["proxy"]["currentModel"].is_null());
            assert!(
                status["proxy"]["error"]
                    .as_str()
                    .unwrap()
                    .contains("unexpectedly")
            );
            break;
        }
        if Instant::now() > deadline {
            panic!("crash was not detected: {status}");
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    let res = srv.chat("a", json!({})).await;
    assert_eq!(res.status(), 200);
    let body: Value = res.json().await.unwrap();
    assert_ne!(body["pid"].as_i64().unwrap() as i32, pid);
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
    let res = srv
        .client()
        .post(format!("{wg}/v1/proxy/download"))
        .json(&json!({"model": "Model-A"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 403);
    let res = srv
        .client()
        .post(format!("{wg}/v1/proxy/download"))
        .header("x-freeside-action", "download")
        .json(&json!({"model": "Model-A"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 202);
    let res = srv
        .client()
        .post(format!("{wg}/v1/proxy/download/cancel"))
        .header("x-freeside-action", "cancel")
        .json(&json!({"model": "Model-A"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 202);
    let status: Value = srv
        .client()
        .get(format!("{wg}/status?format=json"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(status["proxy"]["controlEnabled"], true);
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
    let html = res.text().await.unwrap();
    assert!(html.contains("Freeside"));
    assert!(html.contains("id=\"version\""));
    let status: Value = srv
        .client()
        .get(format!("{}/status?format=json", srv.base))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(status["proxy"]["version"], env!("CARGO_PKG_VERSION"));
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

#[tokio::test]
async fn allowlisted_headers_only_reach_splash() {
    let opts = Options {
        splash_api_key: Some("internal-secret".into()),
        record_headers: true,
        ..Default::default()
    };
    let srv = TestServer::start(opts).await;
    let body = r#"{"model":"a","messages":[]}"#;
    let res = srv
        .client()
        .post(format!("{}/v1/chat/completions", srv.base))
        .header("content-type", "application/json")
        .header("content-encoding", "identity")
        .header("authorization", "Bearer client-key")
        .header("x-api-key", "client-x-key")
        .header("origin", "http://127.0.0.1:8000")
        .header("cookie", "session=secret")
        .header("referer", "http://127.0.0.1:8000/status")
        .header("user-agent", "header-test-client")
        .header("accept", "application/json")
        .header("accept-encoding", "gzip")
        .header("x-forwarded-for", "203.0.113.9")
        .header("x-forwarded-host", "example.com")
        .header("forwarded", "for=203.0.113.9")
        .header("openai-organization", "org-test")
        .header("anthropic-version", "2023-06-01")
        .header("x-request-id", "req-test")
        .header("x-custom-header", "drop-me")
        .body(body)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    assert!(res.headers().get("set-cookie").is_none());

    let event = srv.recorded_request("POST", "/v1/chat/completions");
    assert_eq!(
        recorded_header_names(&event),
        vec![
            "accept",
            "authorization",
            "content-encoding",
            "content-length",
            "content-type",
            "host",
        ]
    );
    // reqwest adds its own default Accept; the client's "application/json" is
    // not forwarded.
    assert_eq!(recorded_header_values(&event, "accept"), vec!["*/*"]);
    assert_eq!(
        recorded_header_values(&event, "content-type"),
        vec!["application/json"]
    );
    assert_eq!(
        recorded_header_values(&event, "content-encoding"),
        vec!["identity"]
    );
    assert_eq!(
        recorded_header_values(&event, "authorization"),
        vec!["Bearer internal-secret"]
    );
    assert_eq!(
        recorded_header_values(&event, "content-length"),
        vec![event["bodyLen"].as_u64().unwrap().to_string()]
    );
    let host = recorded_header_values(&event, "host");
    assert_eq!(host.len(), 1);
    assert!(host[0].starts_with("127.0.0.1:"), "host={host:?}");
}

#[tokio::test]
async fn duplicate_content_headers_and_client_auth_are_dropped_without_internal_key() {
    let opts = Options {
        record_headers: true,
        ..Default::default()
    };
    let srv = TestServer::start(opts).await;
    let body = r#"{"model":"a","messages":[]}"#;
    let res = srv
        .client()
        .post(format!("{}/v1/chat/completions", srv.base))
        .header("content-type", "application/json")
        .header("content-type", "text/plain")
        .header("content-encoding", "identity")
        .header("content-encoding", "gzip")
        .header("authorization", "Bearer client-key")
        .header("x-api-key", "client-x-key")
        .header("origin", "http://127.0.0.1:8000")
        .header("cookie", "session=secret")
        .body(body)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);

    let event = srv.recorded_request("POST", "/v1/chat/completions");
    assert_eq!(
        recorded_header_names(&event),
        vec!["accept", "content-length", "host"]
    );
    assert_eq!(
        recorded_header_values(&event, "content-length"),
        vec![event["bodyLen"].as_u64().unwrap().to_string()]
    );
}

#[tokio::test]
async fn spooled_rewritten_request_forwards_exact_content_length() {
    let srv = TestServer::start(Options {
        max_body_bytes: Some("4M".into()),
        record_headers: true,
        ..Default::default()
    })
    .await;
    let body = serde_json::to_string(&json!({
        "model": "A Alias",
        "messages": [{"role": "user", "content": "p".repeat(600 * 1024)}],
        "fakeEcho": "spool-header-ok"
    }))
    .unwrap();
    let res = srv
        .client()
        .post(format!("{}/v1/chat/completions", srv.base))
        .header("content-type", "application/json")
        .header("cookie", "session=secret")
        .header("x-forwarded-for", "203.0.113.9")
        .body(body.clone())
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let value: Value = res.json().await.unwrap();
    assert_eq!(value["servedModel"], "owner/Model-A");
    assert_eq!(value["echo"], "spool-header-ok");

    let event = srv.recorded_request("POST", "/v1/chat/completions");
    assert_eq!(
        recorded_header_names(&event),
        vec!["accept", "content-length", "content-type", "host"]
    );
    let forwarded_len = event["bodyLen"].as_u64().unwrap();
    assert_ne!(forwarded_len as usize, body.len());
    assert_eq!(
        recorded_header_values(&event, "content-length"),
        vec![forwarded_len.to_string()]
    );
    assert_eq!(
        recorded_header_values(&event, "content-type"),
        vec!["application/json"]
    );
}

#[tokio::test]
async fn forwarded_response_routes_use_same_header_allowlist() {
    let opts = Options {
        splash_api_key: Some("internal-secret".into()),
        record_headers: true,
        ..Default::default()
    };
    let srv = TestServer::start(opts).await;
    for method in ["GET", "DELETE"] {
        let res = srv
            .client()
            .request(
                reqwest::Method::from_bytes(method.as_bytes()).unwrap(),
                format!("{}/v1/responses/resp_test", srv.base),
            )
            .header("authorization", "Bearer client-key")
            .header("x-api-key", "client-x-key")
            .header("origin", "http://127.0.0.1:8000")
            .header("cookie", "session=secret")
            .header("x-forwarded-for", "203.0.113.9")
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 200);

        let event = srv.recorded_request(method, "/v1/responses/resp_test");
        assert_eq!(
            recorded_header_names(&event),
            vec!["accept", "authorization", "content-length", "host"]
        );
        assert_eq!(
            recorded_header_values(&event, "authorization"),
            vec!["Bearer internal-secret"]
        );
        assert_eq!(recorded_header_values(&event, "content-length"), vec!["0"]);
    }
}

#[tokio::test]
async fn missing_model_returns_fast_and_download_button_prepares_it() {
    let cache = tempfile::tempdir().unwrap();
    let opts = Options {
        default_args: vec![
            "--fake-cache-dir".into(),
            cache.path().to_string_lossy().into_owned(),
            "--fake-download-delay-ms".into(),
            "1200".into(),
        ],
        ..Options::default()
    };
    let server = TestServer::start(opts).await;

    // Without the action header, the control route is forbidden.
    let forbidden = server
        .client()
        .post(format!("{}/v1/proxy/download", server.base))
        .json(&json!({"model": "Model-A"}))
        .send()
        .await
        .unwrap();
    assert_eq!(forbidden.status(), 403);

    // The first request probes offline, discovers the missing model, and
    // fails instead of waiting for a Splash download.
    let started = Instant::now();
    let response = server
        .chat(
            "Model-A",
            json!({"messages": [{"role": "user", "content": "hi"}]}),
        )
        .await;
    assert_eq!(response.status(), 409);
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "missing model request should fail fast"
    );
    let body: Value = response.json().await.unwrap();
    assert_eq!(body["error"]["code"], "model_not_available");
    let status: Value = server
        .client()
        .get(format!("{}/status?format=json", server.base))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(status["proxy"]["error"].is_null());
    let model = status["proxy"]["models"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["name"] == "Model-A")
        .unwrap();
    assert_eq!(model["availability"]["state"], "missing");
    assert_eq!(model["state"], "not_loaded");
    let starts = status["proxy"]["stats"]["modelStarts"].as_array().unwrap();
    assert_eq!(starts.last().unwrap()["outcome"], "not_available");
    let log = std::fs::read_to_string(server._dir.path().join("freeside.log")).unwrap();
    assert!(log.contains("model.local.missing"));
    assert!(
        !log.lines()
            .any(|line| line.contains("model.start_failed") && line.contains("Model-A"))
    );

    // Start the background preparation from the status page action.
    let started_download = server
        .client()
        .post(format!("{}/v1/proxy/download", server.base))
        .header("x-freeside-action", "download")
        .json(&json!({"model": "Model-A"}))
        .send()
        .await
        .unwrap();
    assert_eq!(started_download.status(), 202);

    // A second click is rejected while the process is running.
    let duplicate = server
        .client()
        .post(format!("{}/v1/proxy/download", server.base))
        .header("x-freeside-action", "download")
        .json(&json!({"model": "Model-A"}))
        .send()
        .await
        .unwrap();
    assert_eq!(duplicate.status(), 409);

    let status: Value = server
        .client()
        .get(format!("{}/status?format=json", server.base))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let model = status["proxy"]["models"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["name"] == "Model-A")
        .unwrap();
    assert_eq!(model["availability"]["state"], "downloading");
    assert_eq!(status["proxy"]["controlEnabled"], true);
    assert!(status["proxy"]["error"].is_null());

    // The running preparation can be cancelled.
    let cancelled = server
        .client()
        .post(format!("{}/v1/proxy/download/cancel", server.base))
        .header("x-freeside-action", "cancel")
        .json(&json!({"model": "Model-A"}))
        .send()
        .await
        .unwrap();
    assert_eq!(cancelled.status(), 202);
    // Cancelling an already cancelling download is idempotent.
    let cancelled_again = server
        .client()
        .post(format!("{}/v1/proxy/download/cancel", server.base))
        .header("x-freeside-action", "cancel")
        .json(&json!({"model": "Model-A"}))
        .send()
        .await
        .unwrap();
    assert_eq!(cancelled_again.status(), 202);
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let status: Value = server
            .client()
            .get(format!("{}/status?format=json", server.base))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let model = status["proxy"]["models"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["name"] == "Model-A")
            .unwrap();
        if model["availability"]["state"] == "missing" {
            break;
        }
        if Instant::now() > deadline {
            panic!("download was not cancelled: {model}");
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let restarted = server
        .client()
        .post(format!("{}/v1/proxy/download", server.base))
        .header("x-freeside-action", "download")
        .json(&json!({"model": "Model-A"}))
        .send()
        .await
        .unwrap();
    assert_eq!(restarted.status(), 202);

    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let status: Value = server
            .client()
            .get(format!("{}/status?format=json", server.base))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let model = status["proxy"]["models"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["name"] == "Model-A")
            .unwrap();
        if model["availability"]["state"] == "available" {
            break;
        }
        if Instant::now() > deadline {
            panic!("model was not marked available: {model}");
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    let response = server
        .chat(
            "Model-A",
            json!({"messages": [{"role": "user", "content": "hi"}]}),
        )
        .await;
    assert_eq!(response.status(), 200);
}

async fn wait_for_availability(server: &TestServer, model_name: &str, state: &str) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let status: Value = server
            .client()
            .get(format!("{}/status?format=json", server.base))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let model = status["proxy"]["models"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["name"] == model_name)
            .unwrap();
        if model["availability"]["state"] == state {
            return;
        }
        if Instant::now() > deadline {
            panic!("model {model_name} did not reach {state}: {model}");
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn json_event_lines_drive_download_and_availability() {
    let cache = tempfile::tempdir().unwrap();
    let opts = Options {
        default_args: vec![
            "--fake-cache-dir".into(),
            cache.path().to_string_lossy().into_owned(),
            "--fake-download-delay-ms".into(),
            "600".into(),
            "--fake-json-events".into(),
        ],
        ..Default::default()
    };
    let server = TestServer::start(opts).await;
    let response = server.chat("Model-A", json!({})).await;
    assert_eq!(response.status(), 409);

    let started = server
        .client()
        .post(format!("{}/v1/proxy/download", server.base))
        .header("x-freeside-action", "download")
        .json(&json!({"model": "Model-A"}))
        .send()
        .await
        .unwrap();
    assert_eq!(started.status(), 202);
    wait_for_availability(&server, "Model-A", "available").await;
}

#[tokio::test]
async fn serve_record_drives_missing_detection_and_download_without_log_markers() {
    let cache = tempfile::tempdir().unwrap();
    let opts = Options {
        default_args: vec![
            "--fake-cache-dir".into(),
            cache.path().to_string_lossy().into_owned(),
            "--fake-download-delay-ms".into(),
            "400".into(),
            "--fake-serve-record".into(),
            "--fake-serve-record-only".into(),
        ],
        ..Default::default()
    };
    let server = TestServer::start(opts).await;
    let response = server.chat("Model-A", json!({})).await;
    assert_eq!(response.status(), 409);
    wait_for_availability(&server, "Model-A", "missing").await;

    let started = server
        .client()
        .post(format!("{}/v1/proxy/download", server.base))
        .header("x-freeside-action", "download")
        .json(&json!({"model": "Model-A"}))
        .send()
        .await
        .unwrap();
    assert_eq!(started.status(), 202);
    wait_for_availability(&server, "Model-A", "available").await;
}

#[tokio::test]
async fn stale_serve_record_is_ignored_and_log_fallback_starts_model() {
    let opts = Options {
        default_args: vec![
            "--fake-serve-record".into(),
            "--fake-serve-record-stale-pid".into(),
        ],
        ..Default::default()
    };
    let server = TestServer::start(opts).await;
    let response = server.chat("Model-A", json!({})).await;
    assert_eq!(response.status(), 200);
    wait_for_availability(&server, "Model-A", "available").await;
}

#[tokio::test]
async fn unrecognized_splash_output_logs_diagnostic_without_breaking_state() {
    let opts = Options {
        default_args: vec!["--fake-unrecognized-startup".into()],
        ..Default::default()
    };
    let server = TestServer::start(opts).await;
    let response = server.chat("Model-A", json!({})).await;
    assert_eq!(response.status(), 200);
    wait_for_availability(&server, "Model-A", "available").await;

    let log_path = server._dir.path().join("freeside.log");
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let log = std::fs::read_to_string(&log_path).unwrap_or_default();
        if log.contains("splash.output.unrecognized") {
            assert!(log.contains("start:Model-A"));
            break;
        }
        if Instant::now() > deadline {
            panic!("unrecognized Splash output diagnostic was not logged");
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let status: Value = server
        .client()
        .get(format!("{}/status?format=json", server.base))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(status["proxy"]["error"].is_null());
}

#[tokio::test]
async fn startup_checks_all_models_without_downloading() {
    let cache = tempfile::tempdir().unwrap();
    std::fs::write(cache.path().join("owner_Model_A.ready"), b"ready\n").unwrap();
    let opts = Options {
        default_args: vec![
            "--fake-cache-dir".into(),
            cache.path().to_string_lossy().into_owned(),
            "--fake-download-delay-ms".into(),
            "10000".into(),
        ],
        ..Options::default()
    };
    let server = TestServer::start(opts).await;
    let deadline = Instant::now() + Duration::from_secs(6);
    loop {
        let status: Value = server
            .client()
            .get(format!("{}/status?format=json", server.base))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let models = status["proxy"]["models"].as_array().unwrap();
        let state = |name: &str| {
            models.iter().find(|m| m["name"] == name).unwrap()["availability"]["state"]
                .as_str()
                .unwrap()
                .to_string()
        };
        if state("Model-A") == "available" && state("Model-B") == "missing" {
            assert!(status["proxy"]["downloads"].as_array().unwrap().is_empty());
            break;
        }
        if Instant::now() > deadline {
            panic!("startup check did not finish: {models:?}");
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[tokio::test]
async fn startup_checks_complete_despite_serving_request() {
    let cache = tempfile::tempdir().unwrap();
    std::fs::write(cache.path().join("owner_Model_A.ready"), b"ready\n").unwrap();
    let opts = Options {
        default_args: vec![
            "--fake-cache-dir".into(),
            cache.path().to_string_lossy().into_owned(),
            "--fake-download-delay-ms".into(),
            "10000".into(),
            // Keep the serving instance non-idle while the startup checks run.
            "--fake-start-delay-ms".into(),
            "1000".into(),
        ],
        ..Options::default()
    };
    let server = TestServer::start(opts).await;
    // Start Model-A before the startup check loop gets going.
    let res = server.switch("Model-A").await;
    assert_eq!(res.status(), 200);
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let status: Value = server
            .client()
            .get(format!("{}/status?format=json", server.base))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let models = status["proxy"]["models"].as_array().unwrap();
        let state = |name: &str| {
            models.iter().find(|m| m["name"] == name).unwrap()["availability"]["state"]
                .as_str()
                .unwrap()
                .to_string()
        };
        if state("Model-A") == "available" && state("Model-B") == "missing" {
            assert!(status["proxy"]["downloads"].as_array().unwrap().is_empty());
            break;
        }
        if Instant::now() > deadline {
            panic!("startup check did not finish despite serving: {models:?}");
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[tokio::test]
async fn startup_check_failure_sets_error_state() {
    // Splash exits with a non-missing error during the offline check.
    let srv = TestServer::start(Options {
        models: json!([
            {"name": "Bad", "id": "owner/Bad", "args": ["--fake-fail-start"]}
        ]),
        default_model: Some("Bad".into()),
        ..Default::default()
    })
    .await;
    let deadline = Instant::now() + Duration::from_secs(6);
    loop {
        let status: Value = srv
            .client()
            .get(format!("{}/status?format=json", srv.base))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let model = status["proxy"]["models"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["name"] == "Bad")
            .unwrap();
        if model["availability"]["state"] == "failed" {
            assert!(
                model["availability"]["error"]
                    .as_str()
                    .unwrap()
                    .contains("intentional startup failure")
            );
            break;
        }
        if Instant::now() > deadline {
            panic!("startup check did not report failure: {model:?}");
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[tokio::test]
async fn large_request_body_is_spooled_streamed_and_rewritten() {
    let srv = TestServer::start(Options {
        max_body_bytes: Some("4M".into()),
        ..Default::default()
    })
    .await;
    let pid = srv.child_pid();
    let content = "p".repeat(600 * 1024);
    let body = json!({
        "model": "A Alias",
        "messages": [{"role": "user", "content": content}],
        "pad": "q".repeat(300 * 1024),
        "fakeEcho": "spool-ok"
    });
    let res = srv
        .client()
        .post(format!("{}/v1/chat/completions", srv.base))
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let value: Value = res.json().await.unwrap();
    assert_eq!(value["echo"], "spool-ok");
    assert_eq!(value["servedModel"], "owner/Model-A");
    assert_eq!(value["model"], "A Alias");
    assert_eq!(value["usage"]["prompt_tokens"], 100);
    assert!(
        spool_files_for_pid(pid).is_empty(),
        "request spool file was not cleaned up"
    );
}

#[tokio::test]
async fn large_body_over_limit_returns_413_and_cleans_spool() {
    let srv = TestServer::start(Options {
        max_body_bytes: Some("300K".into()),
        ..Default::default()
    })
    .await;
    let pid = srv.child_pid();
    let body = json!({
        "model": "a",
        "messages": [{"role": "user", "content": "x".repeat(400 * 1024)}]
    });
    let res = srv
        .client()
        .post(format!("{}/v1/chat/completions", srv.base))
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 413);
    let value: Value = res.json().await.unwrap();
    assert_eq!(value["error"]["code"], "request_too_large");
    assert!(spool_files_for_pid(pid).is_empty());
}

#[tokio::test]
async fn large_response_is_streamed_with_rewrite_and_metrics() {
    let srv = TestServer::start(Options::default()).await;
    let res = srv
        .chat(
            "A Alias",
            json!({
                "fakeResponsePadBytes": 1_500_000,
                "fakeInputTokens": 12,
                "fakeOutputTokens": 3,
                "fakeCachedTokens": 2
            }),
        )
        .await;
    assert_eq!(res.status(), 200);
    assert!(
        res.headers().get("content-length").is_none(),
        "transformed response should be chunked without Content-Length"
    );
    let value: Value = res.json().await.unwrap();
    assert_eq!(value["model"], "A Alias");
    assert_eq!(value["pad"].as_str().unwrap().len(), 1_500_000);
    assert_eq!(value["usage"]["prompt_tokens"], 12);

    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let status: Value = srv
            .client()
            .get(format!("{}/status?format=json", srv.base))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let session = &status["proxy"]["stats"]["session"]["totals"];
        if session["requests"].as_u64().unwrap_or(0) >= 1 {
            assert_eq!(session["tokensIn"], 12.0);
            assert_eq!(session["tokensOut"], 3.0);
            let last = &status["proxy"]["stats"]["lastGeneration"];
            assert_eq!(last["tokensIn"], 12.0);
            assert_eq!(last["tokensOut"], 3.0);
            assert_eq!(last["cachedTokens"], 2.0);
            break;
        }
        if Instant::now() > deadline {
            panic!("metrics were not recorded: {status}");
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn shutdown_is_bounded_with_stalled_sse_and_cleans_up() {
    let mut srv = TestServer::start(Options {
        shutdown_grace_seconds: Some(0.2),
        ..Default::default()
    })
    .await;
    let res = srv.chat("a", json!({})).await;
    assert_eq!(res.status(), 200);
    let first_body: Value = res.json().await.unwrap();
    let splash_pid = first_body["pid"].as_i64().unwrap() as i32;
    assert!(srv.state_file().exists());

    let res = srv
        .chat(
            "a",
            json!({"messages": [{"role": "user", "content": "x".repeat(64 * 1024)}], "stream": true, "fakeStreamStallMs": 10000}),
    )
    .await;
    assert_eq!(res.status(), 200);
    let mut stream = res.bytes_stream();
    use futures_util::StreamExt;
    let first = tokio::time::timeout(Duration::from_secs(2), stream.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(!first.is_empty());

    let started = Instant::now();
    srv.signal_stop();
    let status = tokio::time::timeout(
        Duration::from_secs(6),
        srv.wait_exit(Duration::from_secs(6)),
    )
    .await
    .expect("freeside did not exit in time")
    .expect("missing exit status");
    assert!(status.success(), "unexpected exit status: {status}");
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "shutdown took too long: {:?}",
        started.elapsed()
    );
    drop(stream);
    assert!(!srv.state_file().exists(), "state file must be removed");
    wait_process_dead(splash_pid).await;
}

#[tokio::test]
async fn shutdown_cancels_slow_start_and_queued_requests() {
    let opts = Options {
        models: json!([
            {"name": "Model-A", "id": "owner/Model-A", "aliases": ["a", "A Alias"]},
            {"name": "Model-B", "id": "owner/Model-B", "aliases": ["b"], "args": ["--fake-slow-start-ms", "60000"]}
        ]),
        shutdown_grace_seconds: Some(0.2),
        ..Default::default()
    };
    let mut srv = TestServer::start(opts).await;
    let base = srv.base.clone();
    let client = srv.client().clone();
    let first_request = tokio::spawn(async move {
        client
            .post(format!("{base}/v1/chat/completions"))
            .json(&json!({"model": "b", "messages": []}))
            .send()
            .await
    });
    let deadline = Instant::now() + Duration::from_secs(3);
    while !srv.state_file().exists() {
        if Instant::now() > deadline {
            panic!("slow model start did not begin");
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let state: Value = serde_json::from_slice(&std::fs::read(srv.state_file()).unwrap()).unwrap();
    let splash_pid = state["pid"].as_i64().unwrap() as i32;
    let base = srv.base.clone();
    let client = srv.client().clone();
    let second_request = tokio::spawn(async move {
        client
            .post(format!("{base}/v1/chat/completions"))
            .json(&json!({"model": "b", "messages": []}))
            .send()
            .await
    });
    tokio::time::sleep(Duration::from_millis(80)).await;

    srv.signal_stop();
    let first = tokio::time::timeout(Duration::from_secs(3), first_request)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(first.status(), 503);
    let value: Value = first.json().await.unwrap();
    assert_eq!(value["error"]["code"], "shutting_down");
    let second = tokio::time::timeout(Duration::from_secs(3), second_request)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(second.status(), 503);
    let value: Value = second.json().await.unwrap();
    assert_eq!(value["error"]["code"], "shutting_down");

    let status = tokio::time::timeout(
        Duration::from_secs(6),
        srv.wait_exit(Duration::from_secs(6)),
    )
    .await
    .expect("freeside did not exit in time")
    .expect("missing exit status");
    assert!(status.success(), "unexpected exit status: {status}");
    assert!(!srv.state_file().exists(), "state file must be removed");
    assert!(
        !process_alive(splash_pid),
        "slow-start Splash child still alive"
    );
}

#[tokio::test]
async fn normal_shutdown_removes_state_file_and_stops_splash() {
    let mut srv = TestServer::start(Options {
        shutdown_grace_seconds: Some(1.0),
        ..Default::default()
    })
    .await;
    let res = srv.chat("a", json!({})).await;
    assert_eq!(res.status(), 200);
    let value: Value = res.json().await.unwrap();
    let splash_pid = value["pid"].as_i64().unwrap() as i32;
    assert!(srv.state_file().exists());

    let started = Instant::now();
    srv.signal_stop();
    let status = tokio::time::timeout(
        Duration::from_secs(5),
        srv.wait_exit(Duration::from_secs(5)),
    )
    .await
    .expect("freeside did not exit in time")
    .expect("missing exit status");
    assert!(status.success(), "unexpected exit status: {status}");
    assert!(started.elapsed() < Duration::from_secs(4));
    assert!(!srv.state_file().exists());
    wait_process_dead(splash_pid).await;
}

#[tokio::test]
async fn idle_shutdown_is_bounded_and_removes_state() {
    let mut srv = TestServer::start(Options {
        shutdown_grace_seconds: Some(0.5),
        ..Default::default()
    })
    .await;
    let started = Instant::now();
    srv.signal_stop();
    let status = tokio::time::timeout(
        Duration::from_secs(5),
        srv.wait_exit(Duration::from_secs(5)),
    )
    .await
    .expect("freeside did not exit in time")
    .expect("missing exit status");
    assert!(status.success(), "unexpected exit status: {status}");
    assert!(started.elapsed() < Duration::from_secs(2));
    assert!(!srv.state_file().exists());
}
