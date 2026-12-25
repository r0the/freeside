//! Minimal Splash test double used by integration tests.
//!
//! Accepts the same base arguments as `splash serve` and implements the small
//! subset of endpoints the router exercises. Everything is Rust only, so the
//! test suite has no Node.js dependency.

use axum::Router;
use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, Method, Request, Response, StatusCode, header};
use axum::routing::any;
use bytes::Bytes;
use serde_json::{Value, json};
use std::process;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tokio::net::TcpListener;

#[derive(Debug)]
struct Args {
    model: String,
    port: u16,
    aliases: Vec<String>,
    start_delay_ms: u64,
    slow_start_ms: u64,
    download_delay_ms: u64,
    warmup_steps: u64,
    warmup_delay_ms: u64,
    fail_start: bool,
    offline: bool,
    json_events: bool,
    unrecognized_startup: bool,
    serve_record: bool,
    serve_record_stale_pid: bool,
    serve_record_only: bool,
    cache_dir: Option<std::path::PathBuf>,
    event_log: Option<std::path::PathBuf>,
    record_headers: bool,
}

fn arg_value(args: &[String], flag: &str) -> Option<String> {
    let i = args.iter().position(|a| a == flag)?;
    args.get(i + 1).cloned()
}

fn parse_args() -> Args {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(model) = arg_value(&args, "--model") else {
        eprintln!("fake-splash: --model and --port are required");
        process::exit(2);
    };
    let Some(port) = arg_value(&args, "--port").and_then(|p| p.parse::<u16>().ok()) else {
        eprintln!("fake-splash: --model and --port are required");
        process::exit(2);
    };
    let mut aliases = Vec::new();
    for i in 0..args.len() {
        if args[i] == "--served-model-name"
            && let Some(a) = args.get(i + 1)
        {
            aliases.push(a.clone());
        }
    }
    for alias in &aliases {
        if alias.is_empty()
            || alias != alias.trim()
            || alias
                .chars()
                .any(|c| c.is_whitespace() || ":/?#[]@%&".contains(c))
        {
            eprintln!(
                "splash serve: error: argument --served-model-name: model alias must be a non-empty name without whitespace or URL delimiters"
            );
            process::exit(2);
        }
    }
    let number = |flag: &str, default: u64| -> u64 {
        arg_value(&args, flag)
            .and_then(|v| v.parse::<f64>().ok())
            .filter(|v| v.is_finite())
            .map(|v| v.max(0.0) as u64)
            .unwrap_or(default)
    };
    let event_log = arg_value(&args, "--fake-event-log")
        .or_else(|| std::env::var("FAKE_SPLASH_EVENT_LOG").ok())
        .filter(|s| !s.is_empty())
        .map(std::path::PathBuf::from);
    Args {
        model,
        port,
        aliases,
        start_delay_ms: number("--fake-start-delay-ms", 50),
        slow_start_ms: number("--fake-slow-start-ms", 0),
        download_delay_ms: number("--fake-download-delay-ms", 0),
        warmup_steps: number("--fake-warmup-steps", 0),
        warmup_delay_ms: number("--fake-warmup-delay-ms", 50),
        fail_start: args.iter().any(|a| a == "--fake-fail-start"),
        offline: args.iter().any(|a| a == "--offline"),
        json_events: args.iter().any(|a| a == "--fake-json-events"),
        unrecognized_startup: args.iter().any(|a| a == "--fake-unrecognized-startup"),
        serve_record: args.iter().any(|a| a == "--fake-serve-record"),
        serve_record_stale_pid: args.iter().any(|a| a == "--fake-serve-record-stale-pid"),
        serve_record_only: args.iter().any(|a| a == "--fake-serve-record-only"),
        cache_dir: arg_value(&args, "--fake-cache-dir").map(std::path::PathBuf::from),
        event_log,
        record_headers: args.iter().any(|a| a == "--fake-record-headers"),
    }
}

fn cache_marker(cache_dir: &std::path::Path, model: &str) -> std::path::PathBuf {
    let safe: String = model
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    cache_dir.join(format!("{safe}.ready"))
}

fn status_line(message: &str) {
    println!("{} {message}", chrono::Local::now().format("%H:%M:%S"));
}

fn emit_loading(json_events: bool, model: &str) {
    if json_events {
        println!("{}", json!({"event": "loading", "model": model}));
    } else {
        status_line(&format!("Loading · {model}"));
    }
}

fn emit_warming(json_events: bool, step: u64, total: u64) {
    if json_events {
        println!(
            "{}",
            json!({"event": "warming_up", "step": step, "total": total})
        );
    } else {
        status_line(&format!("Warming up · {step} of {total} steps"));
    }
}

fn emit_ready(json_events: bool) {
    if json_events {
        println!("{}", json!({"event": "ready"}));
    } else {
        status_line("Ready");
    }
}

fn emit_download_progress(json_events: bool, model: &str, fraction: f64) {
    if json_events {
        let total_bytes = 2_000_000_000.0;
        println!(
            "{}",
            json!({
                "event": "download_progress",
                "repo": model,
                "done_bytes": fraction * total_bytes,
                "total_bytes": total_bytes,
                "percent": fraction * 100.0,
            })
        );
    } else {
        println!(
            "Downloading {}: {:.2} of 2.00 GB ({:.0}%)",
            model,
            fraction * 2.0,
            fraction * 100.0
        );
    }
}

fn fake_runtime_dir() -> Option<std::path::PathBuf> {
    if let Some(dir) = std::env::var_os("FREESIDE_SPLASH_RUNTIME_DIR")
        && !dir.is_empty()
    {
        return Some(std::path::PathBuf::from(dir));
    }
    std::env::var_os("HOME").map(|home| {
        std::path::PathBuf::from(home).join("Library/Application Support/Splash/runtime")
    })
}

struct ServeRecordWriter {
    path: Option<std::path::PathBuf>,
    pid: u32,
}

impl ServeRecordWriter {
    fn new(enabled: bool, port: u16, stale_pid: bool) -> Self {
        let path = enabled
            .then(fake_runtime_dir)
            .flatten()
            .map(|dir| dir.join(format!("serve-{port}.json")));
        let pid = if stale_pid {
            process::id().wrapping_add(1_000_000)
        } else {
            process::id()
        };
        Self { path, pid }
    }

    fn write(&self, mut record: Value) {
        let Some(path) = &self.path else {
            return;
        };
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        record["pid"] = json!(self.pid);
        let sibling = path.with_file_name(format!(
            ".{}.{}",
            path.file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("serve-record"),
            self.pid
        ));
        if std::fs::write(&sibling, record.to_string()).is_err() {
            let _ = std::fs::remove_file(&sibling);
            return;
        }
        if std::fs::rename(&sibling, path).is_err() {
            let _ = std::fs::remove_file(&sibling);
        }
    }

    fn failed(&self, kind: &str, message: &str) {
        self.write(json!({
            "phase": "failed",
            "failure": {"kind": kind, "message": message},
        }));
    }
}

fn record(event_log: Option<&std::path::Path>, line: &str) {
    if let Some(path) = event_log {
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
        {
            let _ = writeln!(f, "{line}");
        }
    }
}

struct FakeState {
    model: String,
    aliases: Vec<String>,
    pid: u32,
    request_no: AtomicU64,
    event_log: Option<std::path::PathBuf>,
    record_headers: bool,
}

impl FakeState {
    fn names(&self) -> Vec<String> {
        let mut names = vec![self.model.clone()];
        names.extend(self.aliases.iter().cloned());
        names
    }
}

fn json_response(status: StatusCode, value: Value) -> Response<Body> {
    let body = serde_json::to_vec(&value).unwrap_or_else(|_| b"{}".to_vec());
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::CONTENT_LENGTH, body.len().to_string())
        .body(Body::from(body))
        .unwrap()
}

fn number_from_payload(payload: &Value, key: &str, default: f64) -> f64 {
    payload
        .get(key)
        .and_then(|v| v.as_f64())
        .filter(|v| v.is_finite())
        .unwrap_or(default)
}

fn integer_value(v: f64) -> Value {
    if v.fract() == 0.0 {
        json!(v as i64)
    } else {
        json!(v)
    }
}

fn header_string(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string())
}

async fn handle(State(state): State<Arc<FakeState>>, req: Request<Body>) -> Response<Body> {
    let method = req.method().clone();
    let path = req.uri().path().to_string();
    let headers = req.headers().clone();
    let body = axum::body::to_bytes(req.into_body(), usize::MAX)
        .await
        .unwrap_or_default();
    let pid = state.pid;

    if state.record_headers {
        let mut recorded = serde_json::Map::new();
        for (name, value) in headers.iter() {
            let values = recorded
                .entry(name.as_str().to_string())
                .or_insert_with(|| Value::Array(Vec::new()));
            if let Some(values) = values.as_array_mut() {
                values.push(json!(String::from_utf8_lossy(value.as_bytes())));
            }
        }
        record(
            state.event_log.as_deref(),
            &json!({
                "event": "request_headers",
                "method": method.as_str(),
                "path": path,
                "bodyLen": body.len(),
                "headers": recorded,
            })
            .to_string(),
        );
    }

    if path == "/ready" {
        return json_response(
            StatusCode::OK,
            json!({"ready": true, "model": state.model, "pid": pid}),
        );
    }
    if path == "/health" {
        return json_response(StatusCode::OK, json!({"status": "ok"}));
    }
    if path == "/status" {
        return json_response(
            StatusCode::OK,
            json!({
                "model": state.model,
                "pid": pid,
                "phase": "ready",
                "memory_pressure": "normal",
                "memory_actual": {
                    "allocated_bytes": 314572800,
                    "current_bytes": 325058560,
                    "peak_bytes": 1073741824,
                },
                "kv": {
                    "active_bytes": 1048576,
                    "allocated_bytes": 2097152,
                },
                "memory_plan": {
                    "device": {
                        "physical_memory_bytes": 68719476736u64,
                        "recommended_max_working_set_bytes": 55662788608u64,
                    },
                },
                "memory_governor": {
                    "host_telemetry": {
                        "phys_footprint_bytes": 400000000,
                        "compressed_bytes": 0,
                        "file_backed_bytes": 0,
                        "inactive_bytes": 0,
                        "filecache_min_bytes": 0,
                    },
                },
            }),
        );
    }
    if path == "/v1/models" && method == Method::GET {
        let data: Vec<Value> = state
            .names()
            .into_iter()
            .map(|id| {
                json!({
                    "id": id,
                    "object": "model",
                    "created": 1,
                    "owned_by": "fake-splash",
                    "root": state.model,
                    "pid": pid,
                })
            })
            .collect();
        return json_response(StatusCode::OK, json!({"object": "list", "data": data}));
    }

    if method == Method::POST
        && matches!(
            path.as_str(),
            "/v1/chat/completions" | "/v1/completions" | "/v1/responses"
        )
    {
        let payload: Value = serde_json::from_slice(&body).unwrap_or_else(|_| json!({}));
        let requested = payload
            .get("model")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| state.model.clone());
        if !state.names().iter().any(|n| n == &requested) {
            return json_response(
                StatusCode::NOT_FOUND,
                json!({
                    "error": {
                        "message": format!("model {requested} not found on this instance"),
                        "type": "invalid_request_error",
                        "code": "model_not_found"
                    }
                }),
            );
        }
        let input_tokens = number_from_payload(&payload, "fakeInputTokens", 100.0);
        let output_tokens = number_from_payload(&payload, "fakeOutputTokens", 5.0);
        let cached_tokens = number_from_payload(&payload, "fakeCachedTokens", 0.0);
        let ttft_ms = number_from_payload(&payload, "fakeTtftMs", 10.0);
        let decode_rate = number_from_payload(&payload, "fakeDecodeTokPerSec", 100.0);
        let request_no = state.request_no.fetch_add(1, Ordering::Relaxed) + 1;
        let effort = payload
            .get("fakeEffort")
            .or_else(|| payload.get("reasoning_effort"))
            .and_then(|v| v.as_str())
            .unwrap_or("absent");
        println!(
            "Started · request {request_no} · input {} · cached {} · reuse ended: nothing matched · effort {effort} · thinking on",
            integer_value(input_tokens),
            integer_value(cached_tokens)
        );
        let usage = json!({
            "prompt_tokens": integer_value(input_tokens),
            "completion_tokens": integer_value(output_tokens),
            "total_tokens": integer_value(input_tokens + output_tokens),
            "prompt_tokens_details": {"cached_tokens": integer_value(cached_tokens)},
        });
        println!(
            "TTFT of request {request_no}: {} ms: own prefill {}, claim wait 0, decode 0, other prefill 0, unit wait 0, rest 1",
            integer_value(ttft_ms),
            integer_value((ttft_ms - 1.0).max(0.0))
        );
        println!(
            "Done · request {request_no} · input {} · cached {} · output {} · TTFT {}ms · {} tok/s · 1 tok/cycle",
            integer_value(input_tokens),
            integer_value(cached_tokens),
            integer_value(output_tokens),
            integer_value(ttft_ms),
            integer_value(decode_rate)
        );

        if payload.get("stream").and_then(|v| v.as_bool()) == Some(true) {
            let stall_ms = number_from_payload(&payload, "fakeStreamStallMs", 0.0).max(0.0) as u64;
            let frame = |step: u32, with_usage: bool| -> Bytes {
                let mut obj = json!({
                    "model": state.model,
                    "pid": pid,
                    "step": step,
                    "choices": [{"index": 0, "delta": {"content": format!("s{step}")}}],
                });
                if with_usage {
                    obj["usage"] = usage.clone();
                }
                Bytes::from(format!("data: {obj}\n\n"))
            };
            let frames = vec![
                frame(1, false),
                frame(2, false),
                frame(3, true),
                Bytes::from_static(b"data: [DONE]\n\n"),
            ];
            let stream = futures_util::stream::unfold(
                (frames.into_iter(), 0usize),
                move |(mut iter, idx)| async move {
                    let frame = iter.next()?;
                    if idx > 0 {
                        let delay = if stall_ms > 0 && idx == 1 {
                            Duration::from_millis(stall_ms)
                        } else if idx == 3 {
                            Duration::from_millis(5)
                        } else {
                            Duration::from_millis(40)
                        };
                        tokio::time::sleep(delay).await;
                    }
                    let next_idx = idx + 1;
                    Some((Ok::<Bytes, std::io::Error>(frame), (iter, next_idx)))
                },
            );
            return Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, "text/event-stream; charset=utf-8")
                .header(header::CACHE_CONTROL, "no-cache")
                .body(Body::from_stream(stream))
                .unwrap();
        }

        let delay_ms = number_from_payload(&payload, "fakeDelayMs", 0.0).max(0.0) as u64;
        if delay_ms > 0 {
            tokio::time::sleep(Duration::from_millis(delay_ms)).await;
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let received_auth = header_string(&headers, "authorization");
        let received_api_key = header_string(&headers, "x-api-key");
        let mut response = json!({
            "id": "fake-completion",
            "model": state.model,
            "pid": pid,
            "servedModel": requested,
            "content": format!("hello from {}", state.model),
            "receivedAuth": received_auth,
            "receivedApiKey": received_api_key,
            "usage": usage,
        });
        if let Some(echo) = payload.get("fakeEcho") {
            response["echo"] = echo.clone();
        }
        if let Some(pad_bytes) = payload.get("fakeResponsePadBytes").and_then(|v| v.as_u64()) {
            let n = (pad_bytes as usize).min(16 * 1024 * 1024);
            response["pad"] = json!("x".repeat(n));
        }
        return json_response(StatusCode::OK, response);
    }

    json_response(
        StatusCode::OK,
        json!({"path": path, "method": method.as_str(), "model": state.model, "pid": pid}),
    )
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut sig) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            sig.recv().await;
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        _ = ctrl_c => {}
        _ = terminate => {}
    }
}

#[tokio::main]
async fn main() {
    let args = parse_args();
    let pid = process::id();
    let serve_record =
        ServeRecordWriter::new(args.serve_record, args.port, args.serve_record_stale_pid);
    serve_record.write(json!({"phase": "starting"}));
    record(
        args.event_log.as_deref(),
        &format!("start {} {}", pid, args.model),
    );
    println!(
        "Fake Splash starting for {} on port {} (PID {})",
        args.model, args.port, pid
    );

    if args.fail_start {
        tokio::time::sleep(Duration::from_millis(20)).await;
        serve_record.failed(
            "internal",
            "intentional startup failure (--fake-fail-start)",
        );
        eprintln!("Fake Splash: intentional startup failure (--fake-fail-start)");
        process::exit(3);
    }

    if args.offline
        && let Some(dir) = &args.cache_dir
        && !cache_marker(dir, &args.model).exists()
    {
        let message = format!(
            "model {} is not installed locally (HF_HUB_OFFLINE is set)",
            args.model
        );
        serve_record.failed("install", &message);
        if args.serve_record_only {
            eprintln!("Fake Splash: model {} unavailable", args.model);
        } else if args.json_events {
            println!("{}", json!({"event": "missing_model", "model": args.model}));
            eprintln!("Fake Splash: model {} unavailable", args.model);
        } else {
            eprintln!("Fake Splash: {message}");
        }
        process::exit(4);
    }

    tokio::time::sleep(Duration::from_millis(args.start_delay_ms)).await;
    if !args.offline && args.slow_start_ms > 0 {
        tokio::time::sleep(Duration::from_millis(args.slow_start_ms)).await;
    }

    if args.unrecognized_startup {
        println!("Downloading ??? malformed progress line");
    }

    if args.warmup_steps > 0 {
        if !args.serve_record_only {
            emit_loading(args.json_events, &args.model);
        }
        serve_record.write(json!({"phase": "loading"}));
        for step in 0..=args.warmup_steps {
            if !args.serve_record_only {
                emit_warming(args.json_events, step, args.warmup_steps);
            }
            serve_record.write(json!({
                "phase": "warming",
                "warmup": {"steps_done": step, "steps": args.warmup_steps},
            }));
            if step >= args.warmup_steps {
                break;
            }
            tokio::time::sleep(Duration::from_millis(args.warmup_delay_ms)).await;
        }
    }

    if args.download_delay_ms > 0 && !args.offline {
        println!(
            "Fetching 1 file(s), 2.00 GB, from {}@fake; cached files are reused.",
            args.model
        );
        let steps = 4u64;
        for i in 0..=steps {
            let fraction = i as f64 / steps as f64;
            if !args.serve_record_only {
                emit_download_progress(args.json_events, &args.model, fraction);
            }
            if i < steps {
                tokio::time::sleep(Duration::from_millis(
                    (args.download_delay_ms / steps).max(1),
                ))
                .await;
            }
        }
    }

    if let Some(dir) = &args.cache_dir {
        let _ = std::fs::create_dir_all(dir);
        let _ = std::fs::write(cache_marker(dir, &args.model), b"ready\n");
    }
    if !args.serve_record_only {
        emit_loading(args.json_events, &args.model);
    }
    serve_record.write(json!({"phase": "loading"}));

    let listener = match TcpListener::bind(("127.0.0.1", args.port)).await {
        Ok(l) => l,
        Err(e) => {
            serve_record.failed("port", &format!("could not bind port {}: {e}", args.port));
            eprintln!("fake-splash: could not bind port {}: {e}", args.port);
            process::exit(1);
        }
    };
    let state = Arc::new(FakeState {
        model: args.model.clone(),
        aliases: args.aliases.clone(),
        pid,
        request_no: AtomicU64::new(0),
        event_log: args.event_log.clone(),
        record_headers: args.record_headers,
    });
    let app = Router::new().fallback(any(handle)).with_state(state);
    serve_record.write(json!({"phase": "ready"}));
    if !args.serve_record_only {
        emit_ready(args.json_events);
    }
    let serve = axum::serve(listener, app).with_graceful_shutdown(shutdown_signal());
    if let Err(e) = serve.await {
        eprintln!("fake-splash: server error: {e}");
        process::exit(1);
    }
    println!("Fake Splash received shutdown signal, stopping ...");
    serve_record.failed("stopped", "server stopped");
    record(
        args.event_log.as_deref(),
        &format!("exit {} {} code=0", pid, args.model),
    );
}
