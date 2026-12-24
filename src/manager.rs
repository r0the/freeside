use crate::config::{Config, is_valid_splash_alias_name};
use crate::error::ApiError;
use crate::logger::Logger;
use crate::stats::{Counter, StatRecord, StatsStore, now_iso, summarize_records};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashSet, VecDeque};
use std::fs;
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::{Mutex, Notify, oneshot};

const SPLASH_LOG_MAX_LINES: usize = 100_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Stopped,
    Starting,
    Ready,
    Stopping,
    Failed,
}

impl Phase {
    pub fn as_str(&self) -> &'static str {
        match self {
            Phase::Stopped => "stopped",
            Phase::Starting => "starting",
            Phase::Ready => "ready",
            Phase::Stopping => "stopping",
            Phase::Failed => "failed",
        }
    }
}

#[derive(Debug, Clone)]
pub struct SplashLogLine {
    pub seq: u64,
    pub ts: String,
    pub line: String,
}

#[derive(Debug)]
struct SplashLog {
    instance_id: u64,
    model: Option<String>,
    model_id: Option<String>,
    seq: u64,
    lines: VecDeque<SplashLogLine>,
    truncated: bool,
    dropped_lines: u64,
}

impl SplashLog {
    fn new() -> Self {
        Self {
            instance_id: 0,
            model: None,
            model_id: None,
            seq: 0,
            lines: VecDeque::new(),
            truncated: false,
            dropped_lines: 0,
        }
    }
}

#[derive(Debug, Clone)]
struct ActiveRequest {
    id: u64,
    method: String,
    path: String,
    model: String,
    upstream_model: String,
    client: Option<String>,
    streaming: bool,
    queue_wait_ms: Option<f64>,
    generation: bool,
    started_at: String,
    started_ms: Instant,
    tokens_in: Option<f64>,
    tokens_out: Option<f64>,
    cached_tokens: Option<f64>,
    ttft_ms: Option<f64>,
    prefill_ms: Option<f64>,
    decode_ms: Option<f64>,
    decode_tok_per_sec: Option<f64>,
    splash_request: Option<u64>,
    effort: Option<String>,
}

#[derive(Debug, Clone)]
struct ModelHistoryEntry {
    model_key: usize,
    started_at: Option<String>,
    ready_at: Option<String>,
    duration_ms: u64,
    outcome: String,
    error: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct MetricsPatch {
    pub tokens_in: Option<f64>,
    pub tokens_out: Option<f64>,
    pub cached_tokens: Option<f64>,
    pub ttft_ms: Option<f64>,
    pub prefill_ms: Option<f64>,
    pub decode_ms: Option<f64>,
    pub decode_tok_per_sec: Option<f64>,
    pub splash_request: Option<u64>,
    pub effort: Option<String>,
}

struct Inner {
    phase: Phase,
    current_model: Option<usize>,
    last_model: Option<usize>,
    pid: Option<u32>,
    error: Option<String>,
    started_at: Option<String>,
    started_instant: Option<Instant>,
    ready_at: Option<String>,
    last_switch_ms: Option<u64>,
    pending_switch: Option<String>,
    shutting_down: bool,
    instance_seq: u64,
    next_request_id: u64,
    next_queue_id: u64,
    request_counts: Counter,
    by_model_counts: BTreeMap<String, Counter>,
    model_history: VecDeque<ModelHistoryEntry>,
    last_generation: Option<Value>,
    session_records: Vec<StatRecord>,
    active: BTreeMap<u64, ActiveRequest>,
    splash_log: SplashLog,
    memory_samples: VecDeque<Value>,
    downloads: BTreeMap<String, Value>,
    loading_progress: Option<Value>,
    stats_store: StatsStore,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueueKind {
    Request,
    Switch,
}

struct QueueEntry {
    model: usize,
    kind: QueueKind,
    previous_model: Option<String>,
    created_at: Instant,
    tx: oneshot::Sender<Result<Grant, ApiError>>,
}

pub struct Grant {
    pub previous_model: Option<String>,
    pub lease: Option<Lease>,
}

pub struct Lease {
    manager: Arc<Manager>,
}

impl Drop for Lease {
    fn drop(&mut self) {
        self.manager.active_count.fetch_sub(1, Ordering::AcqRel);
        self.manager.lease_notify.notify_waiters();
    }
}

pub struct Manager {
    pub cfg: Arc<Config>,
    pub logger: Logger,
    pub client: reqwest::Client,
    proxy_started_at: String,
    proxy_started_instant: Instant,
    inner: Mutex<Inner>,
    queue: Mutex<VecDeque<QueueEntry>>,
    wake: Notify,
    lease_notify: Notify,
    active_count: AtomicUsize,
    child: Mutex<Option<Child>>,
}

impl Manager {
    pub async fn new(cfg: Arc<Config>, logger: Logger) -> Arc<Self> {
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .expect("http client");
        let stats_store = StatsStore::load(Some(cfg.splash.stats_file.clone()));
        let mgr = Arc::new(Self {
            cfg,
            logger,
            client,
            proxy_started_at: now_iso(),
            proxy_started_instant: Instant::now(),
            inner: Mutex::new(Inner {
                phase: Phase::Stopped,
                current_model: None,
                last_model: None,
                pid: None,
                error: None,
                started_at: None,
                started_instant: None,
                ready_at: None,
                last_switch_ms: None,
                pending_switch: None,
                shutting_down: false,
                instance_seq: 0,
                next_request_id: 1,
                next_queue_id: 1,
                request_counts: Counter::default(),
                by_model_counts: BTreeMap::new(),
                model_history: VecDeque::new(),
                last_generation: None,
                session_records: Vec::new(),
                active: BTreeMap::new(),
                splash_log: SplashLog::new(),
                memory_samples: VecDeque::new(),
                downloads: BTreeMap::new(),
                loading_progress: None,
                stats_store,
            }),
            queue: Mutex::new(VecDeque::new()),
            wake: Notify::new(),
            lease_notify: Notify::new(),
            active_count: AtomicUsize::new(0),
            child: Mutex::new(None),
        });
        mgr.cleanup_stale().await;
        let scheduler_mgr = mgr.clone();
        tokio::spawn(async move {
            scheduler_mgr.scheduler_loop().await;
        });
        let memory_mgr = mgr.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(3)).await;
                memory_mgr.sample_memory().await;
            }
        });
        mgr
    }

    async fn cleanup_stale(&self) {
        let sf = &self.cfg.splash.state_file;
        let Ok(raw) = fs::read_to_string(sf) else {
            return;
        };
        let Ok(info) = serde_json::from_str::<Value>(&raw) else {
            let _ = fs::remove_file(sf);
            return;
        };
        let pid = info.get("pid").and_then(|v| v.as_i64()).unwrap_or(-1);
        if pid <= 1 || !is_alive(pid as i32) {
            let _ = fs::remove_file(sf);
            return;
        }
        let cmd = process_command_line(pid as i32).unwrap_or_default();
        let port = self.cfg.splash.port.to_string();
        let looks_ours = cmd.to_lowercase().contains("splash")
            && cmd.split_whitespace().any(|w| w == "serve")
            && (cmd.contains(&format!("--port {port}")) || cmd.contains(&format!("--port={port}")));
        if !looks_ours {
            self.logger.warn(
                "cleanup.orphan_skipped",
                &format!("State file references PID {pid}, but it is not our Splash instance; leaving it untouched"),
                Map::new(),
            );
            let _ = fs::remove_file(sf);
            return;
        }
        self.logger.warn(
            "cleanup.orphan",
            &format!("found orphaned Splash instance (PID {pid}, port {port}); terminating it"),
            Logger::with_fields(vec![
                ("pid", json!(pid)),
                ("port", json!(self.cfg.splash.port)),
            ]),
        );
        let pgid = process_group_id(pid as i32);
        let signal = |sig: i32| unsafe {
            if pgid == Some(pid as i32) {
                libc::kill(-(pid as i32), sig);
            } else {
                libc::kill(pid as i32, sig);
            }
        };
        signal(libc::SIGTERM);
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline && is_alive(pid as i32) {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        if is_alive(pid as i32) {
            signal(libc::SIGKILL);
            let deadline2 = Instant::now() + Duration::from_secs(2);
            while Instant::now() < deadline2 && is_alive(pid as i32) {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
        let _ = fs::remove_file(sf);
    }

    pub async fn acquire(
        self: &Arc<Self>,
        model: usize,
        kind: QueueKind,
    ) -> Result<Grant, ApiError> {
        let rx = {
            let (tx, rx) = oneshot::channel();
            let previous_model = {
                let mut inner = self.inner.lock().await;
                inner.next_queue_id += 1;
                inner.current_model.map(|k| self.cfg.models[k].name.clone())
            };
            self.queue.lock().await.push_back(QueueEntry {
                model,
                kind,
                previous_model,
                created_at: Instant::now(),
                tx,
            });
            self.wake.notify_one();
            rx
        };
        match rx.await {
            Ok(res) => res,
            Err(_) => Err(ApiError::new(
                503,
                "shutting_down",
                "freeside is shutting down",
            )),
        }
    }

    async fn scheduler_loop(self: Arc<Self>) {
        loop {
            let front_model = loop {
                if self.is_shutting_down().await {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    continue;
                }
                {
                    let mut q = self.queue.lock().await;
                    while let Some(f) = q.front() {
                        if f.tx.is_closed() {
                            q.pop_front();
                        } else {
                            break;
                        }
                    }
                    if let Some(f) = q.front() {
                        break f.model;
                    }
                }
                self.wake.notified().await;
            };

            let current_ready = {
                let inner = self.inner.lock().await;
                if inner.phase == Phase::Ready {
                    inner.current_model
                } else {
                    None
                }
            };

            if current_ready == Some(front_model) {
                // Serve all consecutive queue entries for this model.
                loop {
                    let entry = {
                        let mut q = self.queue.lock().await;
                        while let Some(f) = q.front() {
                            if f.tx.is_closed() {
                                q.pop_front();
                            } else {
                                break;
                            }
                        }
                        match q.front() {
                            Some(f) if f.model == front_model => q.pop_front(),
                            _ => None,
                        }
                    };
                    let Some(entry) = entry else { break };
                    let previous = entry.previous_model.clone();
                    let lease = if entry.kind == QueueKind::Request {
                        self.active_count.fetch_add(1, Ordering::AcqRel);
                        Some(Lease {
                            manager: self.clone(),
                        })
                    } else {
                        None
                    };
                    let _ = entry.tx.send(Ok(Grant {
                        previous_model: previous,
                        lease,
                    }));
                }
                continue;
            }

            // Model switch required.
            match self.switch_to(front_model).await {
                Ok(()) => {}
                Err(err) => {
                    // Respond to all waiting entries with the error.
                    let mut drained = Vec::new();
                    {
                        let mut q = self.queue.lock().await;
                        while let Some(e) = q.pop_front() {
                            drained.push(e);
                        }
                    }
                    for e in drained {
                        let _ = e.tx.send(Err(err.clone()));
                    }
                }
            }
        }
    }

    async fn is_shutting_down(&self) -> bool {
        self.inner.lock().await.shutting_down
    }

    async fn switch_to(self: &Arc<Self>, target: usize) -> Result<(), ApiError> {
        let previous = {
            let mut inner = self.inner.lock().await;
            if inner.shutting_down {
                return Err(ApiError::new(
                    503,
                    "shutting_down",
                    "freeside is shutting down",
                ));
            }
            inner.pending_switch = Some(self.cfg.models[target].name.clone());
            inner.current_model
        };
        let switch_started = Instant::now();
        let active_at_start = self.active_count.load(Ordering::Acquire);
        self.logger.info(
            "model.switch",
            &format!(
                "Model switch {} -> {}",
                previous
                    .map(|k| self.cfg.models[k].name.as_str())
                    .unwrap_or("-"),
                self.cfg.models[target].name
            ),
        );

        if previous.is_some() && self.active_count.load(Ordering::Acquire) > 0 {
            let drain = Duration::from_millis(self.cfg.splash.drain_wait_ms);
            if !drain.is_zero() {
                let deadline = Instant::now() + drain;
                loop {
                    if self.active_count.load(Ordering::Acquire) == 0 {
                        break;
                    }
                    let now = Instant::now();
                    if now >= deadline {
                        self.logger.warn(
                            "model.switch.drain_timeout",
                            "Drain timeout expired; terminating running requests",
                            Map::new(),
                        );
                        break;
                    }
                    let wait = (deadline - now).min(Duration::from_millis(50));
                    tokio::select! {
                        _ = self.lease_notify.notified() => {}
                        _ = tokio::time::sleep(wait) => {}
                    }
                }
            }
        }

        if previous.is_some() || self.child.lock().await.is_some() {
            self.stop_current().await;
        }

        let start_result = self.start_model(target).await;
        {
            let mut inner = self.inner.lock().await;
            inner.pending_switch = None;
        }
        match start_result {
            Ok(()) => {
                let elapsed = switch_started.elapsed().as_millis() as u64;
                let mut inner = self.inner.lock().await;
                inner.last_switch_ms = Some(elapsed);
                inner.last_model = previous;
                // Model history: ready
                if let Some(entry) = inner.model_history.back_mut()
                    && entry.model_key == target
                    && entry.outcome == "ready"
                {
                    // already set in start_model
                }
                drop(inner);
                self.logger.info(
                    "model.switch.done",
                    &format!(
                        "Model {} ready after {} ms (drain started with {} active requests)",
                        self.cfg.models[target].name, elapsed, active_at_start
                    ),
                );
                Ok(())
            }
            Err(message) => {
                self.logger.error(
                    "model.switch.failed",
                    &format!("Model switch failed: {message}"),
                    Map::new(),
                );
                Err(ApiError::engine_failed(message))
            }
        }
    }

    async fn stop_current(&self) {
        let child_opt = self.child.lock().await.take();
        {
            let mut inner = self.inner.lock().await;
            inner.phase = Phase::Stopping;
        }
        let Some(mut child) = child_opt else {
            return;
        };
        let pid = child.id();
        if let Some(pid) = pid {
            unsafe {
                libc::kill(-(pid as i32), libc::SIGTERM);
            }
        }
        let timeout = Duration::from_millis(self.cfg.splash.shutdown_timeout_ms);
        let exited = tokio::time::timeout(timeout, child.wait()).await.is_ok();
        if !exited {
            if let Some(pid) = pid {
                unsafe {
                    libc::kill(-(pid as i32), libc::SIGKILL);
                }
            }
            let _ = child.kill().await;
            let _ = child.wait().await;
        }
        {
            let mut inner = self.inner.lock().await;
            inner.pid = None;
            inner.phase = Phase::Stopped;
        }
        let _ = fs::remove_file(&self.cfg.splash.state_file);
        self.logger.info("model.stop", "Splash instance stopped");
    }

    async fn start_model(self: &Arc<Self>, model_key: usize) -> Result<(), String> {
        let model = &self.cfg.models[model_key];
        let instance_id = {
            let mut inner = self.inner.lock().await;
            inner.instance_seq += 1;
            let instance_id = inner.instance_seq;
            inner.phase = Phase::Starting;
            inner.current_model = Some(model_key);
            inner.error = None;
            inner.started_at = Some(now_iso());
            inner.started_instant = Some(Instant::now());
            inner.ready_at = None;
            inner.pid = None;
            inner.downloads.clear();
            inner.loading_progress = None;
            let mut log = SplashLog::new();
            log.instance_id = instance_id;
            log.model = Some(model.name.clone());
            log.model_id = Some(model.id.clone());
            inner.splash_log = log;
            instance_id
        };
        let _ = instance_id;
        let started = Instant::now();
        self.logger.event(
            "info",
            "model.start",
            &format!("Starting Splash for model {}", model.name),
            Logger::with_fields(vec![
                ("model", json!(model.name)),
                ("upstreamModel", json!(model.id)),
            ]),
        );

        let mut args: Vec<String> = vec![
            "serve".into(),
            "--model".into(),
            model.id.clone(),
            "--port".into(),
            self.cfg.splash.port.to_string(),
        ];
        let mut seen = HashSet::new();
        for n in std::iter::once(&model.name).chain(model.aliases.iter()) {
            if n == &model.id || !is_valid_splash_alias_name(n) {
                continue;
            }
            if seen.insert(n.clone()) {
                args.push("--served-model-name".into());
                args.push(n.clone());
            }
        }
        args.extend(self.cfg.splash.default_args.iter().cloned());
        args.extend(model.args.iter().cloned());

        let mut cmd = Command::new(&self.cfg.splash.command);
        cmd.args(&args);
        cmd.stdin(Stdio::null());
        cmd.stdout(Stdio::piped());
        cmd.stderr(Stdio::piped());
        cmd.envs(&self.cfg.splash.env);
        cmd.envs(&model.env);
        if let Some(key) = &self.cfg.splash.api_key {
            cmd.env("SPLASH_API_KEY", key);
        }
        #[cfg(unix)]
        unsafe {
            cmd.pre_exec(|| {
                libc::setpgid(0, 0);
                Ok(())
            });
        }

        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                let msg = format!("Splash could not be started: {e}");
                self.mark_start_failed(model_key, &msg, started).await;
                return Err(msg);
            }
        };
        let pid = child.id();
        {
            let mut inner = self.inner.lock().await;
            inner.pid = pid;
        }
        if let Some(pid) = pid {
            self.write_state_file(pid, &model.name, &model.id);
        }

        if let Some(stdout) = child.stdout.take() {
            self.spawn_log_reader(stdout, false);
        }
        if let Some(stderr) = child.stderr.take() {
            self.spawn_log_reader(stderr, true);
        }
        *self.child.lock().await = Some(child);

        let deadline = Instant::now() + Duration::from_millis(self.cfg.splash.start_timeout_ms);
        let ready_url = format!("http://127.0.0.1:{}/ready", self.cfg.splash.port);
        loop {
            // Check child process status
            {
                let mut guard = self.child.lock().await;
                if let Some(c) = guard.as_mut() {
                    match c.try_wait() {
                        Ok(Some(status)) => {
                            drop(guard);
                            let msg = format!("Splash exited during startup ({status})");
                            self.stop_current().await;
                            self.mark_start_failed(model_key, &msg, started).await;
                            return Err(msg);
                        }
                        Ok(None) => {}
                        Err(e) => {
                            drop(guard);
                            let msg = format!("Could not read Splash process status: {e}");
                            self.stop_current().await;
                            self.mark_start_failed(model_key, &msg, started).await;
                            return Err(msg);
                        }
                    }
                } else {
                    drop(guard);
                    let msg = "Splash process is not running".to_string();
                    self.mark_start_failed(model_key, &msg, started).await;
                    return Err(msg);
                }
            }

            match self
                .client
                .get(&ready_url)
                .timeout(Duration::from_millis(500))
                .send()
                .await
            {
                Ok(r) if r.status().is_success() => break,
                _ => {}
            }
            if Instant::now() >= deadline {
                let msg = format!(
                    "Splash did not become ready in time ({} min)",
                    self.cfg.splash.start_timeout_ms / 60_000
                );
                self.stop_current().await;
                self.mark_start_failed(model_key, &msg, started).await;
                return Err(msg);
            }
            tokio::time::sleep(Duration::from_millis(150)).await;
        }

        let elapsed = started.elapsed().as_millis() as u64;
        {
            let mut inner = self.inner.lock().await;
            inner.phase = Phase::Ready;
            inner.ready_at = Some(now_iso());
            inner.error = None;
            inner.loading_progress = None;
            let started_at = inner.started_at.clone();
            let ready_at = inner.ready_at.clone();
            inner.model_history.push_back(ModelHistoryEntry {
                model_key,
                started_at,
                ready_at,
                duration_ms: elapsed,
                outcome: "ready".into(),
                error: None,
            });
            while inner.model_history.len() > 20 {
                inner.model_history.pop_front();
            }
        }
        self.write_state_file_ready(pid, &model.name, &model.id);
        self.logger.event(
            "info",
            "model.ready",
            &format!("Model {} ready after {} ms", model.name, elapsed),
            Logger::with_fields(vec![
                ("model", json!(model.name)),
                ("upstreamModel", json!(model.id)),
                ("durationMs", json!(elapsed)),
                ("pid", json!(pid)),
            ]),
        );
        Ok(())
    }

    async fn mark_start_failed(&self, model_key: usize, message: &str, started: Instant) {
        let elapsed = started.elapsed().as_millis() as u64;
        {
            let mut inner = self.inner.lock().await;
            inner.phase = Phase::Failed;
            inner.error = Some(message.to_string());
            inner.pid = None;
            inner.ready_at = None;
            let started_at = inner.started_at.clone();
            inner.model_history.push_back(ModelHistoryEntry {
                model_key,
                started_at,
                ready_at: None,
                duration_ms: elapsed,
                outcome: "failed".into(),
                error: Some(message.to_string()),
            });
            while inner.model_history.len() > 20 {
                inner.model_history.pop_front();
            }
        }
        self.logger.error(
            "model.start_failed",
            &format!("Model start failed: {message}"),
            Logger::with_fields(vec![
                ("model", json!(self.cfg.models[model_key].name)),
                ("durationMs", json!(elapsed)),
            ]),
        );
    }

    fn spawn_log_reader<R>(self: &Arc<Self>, stream: R, is_stderr: bool)
    where
        R: tokio::io::AsyncRead + Unpin + Send + 'static,
    {
        let mgr = self.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(stream).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let cleaned = crate::logger::strip_ansi(&line);
                if cleaned.trim().is_empty() {
                    continue;
                }
                let mut inner = mgr.inner.lock().await;
                inner.splash_log.seq += 1;
                let seq = inner.splash_log.seq;
                if inner.splash_log.lines.len() >= SPLASH_LOG_MAX_LINES {
                    inner.splash_log.lines.pop_front();
                    inner.splash_log.truncated = true;
                    inner.splash_log.dropped_lines += 1;
                }
                inner.splash_log.lines.push_back(SplashLogLine {
                    seq,
                    ts: now_iso(),
                    line: cleaned.clone(),
                });
                observe_splash_line(&mut inner, &cleaned);
                drop(inner);
                let msg = if is_stderr {
                    format!("[stderr] {cleaned}")
                } else {
                    cleaned
                };
                mgr.logger.event("info", "splash.output", &msg, Map::new());
            }
        });
    }

    fn write_state_file(&self, pid: u32, model_name: &str, model_id: &str) {
        let _ = write_state(
            &self.cfg.splash.state_file,
            json!({
                "pid": pid,
                "port": self.cfg.splash.port,
                "model": model_name,
                "upstreamModel": model_id,
                "phase": "starting",
                "startedAt": now_iso(),
            }),
        );
    }

    fn write_state_file_ready(&self, pid: Option<u32>, model_name: &str, model_id: &str) {
        if let Some(pid) = pid {
            let _ = write_state(
                &self.cfg.splash.state_file,
                json!({
                    "pid": pid,
                    "port": self.cfg.splash.port,
                    "model": model_name,
                    "upstreamModel": model_id,
                    "phase": "ready",
                    "readyAt": now_iso(),
                }),
            );
        }
    }

    pub async fn shutdown(&self) {
        {
            let mut inner = self.inner.lock().await;
            inner.shutting_down = true;
        }
        {
            let mut q = self.queue.lock().await;
            while let Some(e) = q.pop_front() {
                let _ = e.tx.send(Err(ApiError::new(
                    503,
                    "shutting_down",
                    "freeside is shutting down",
                )));
            }
        }
        self.stop_current().await;
        let _ = fs::remove_file(&self.cfg.splash.state_file);
        self.logger.info("proxy.stop", "Freeside gestoppt");
    }

    pub async fn phase(&self) -> Phase {
        self.inner.lock().await.phase
    }

    pub async fn ready_info(&self) -> (bool, String, Option<String>) {
        let inner = self.inner.lock().await;
        let ready = inner.phase == Phase::Ready && inner.pid.is_some() && !inner.shutting_down;
        (
            ready,
            inner.phase.as_str().to_string(),
            inner.current_model.map(|k| self.cfg.models[k].name.clone()),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn begin_request(
        &self,
        method: &str,
        path: &str,
        upstream_model: &str,
        model_key: usize,
        client: Option<String>,
        streaming: bool,
        queue_wait_ms: Option<f64>,
        generation: bool,
    ) -> u64 {
        let mut inner = self.inner.lock().await;
        let id = inner.next_request_id;
        inner.next_request_id += 1;
        inner.request_counts.total += 1;
        let model_name = self.cfg.models[model_key].name.clone();
        inner
            .by_model_counts
            .entry(model_name.clone())
            .or_default()
            .total += 1;
        inner.active.insert(
            id,
            ActiveRequest {
                id,
                method: method.to_string(),
                path: path.to_string(),
                model: model_name,
                upstream_model: upstream_model.to_string(),
                client,
                streaming,
                queue_wait_ms,
                generation,
                started_at: now_iso(),
                started_ms: Instant::now(),
                tokens_in: None,
                tokens_out: None,
                cached_tokens: None,
                ttft_ms: None,
                prefill_ms: None,
                decode_ms: None,
                decode_tok_per_sec: None,
                splash_request: None,
                effort: None,
            },
        );
        id
    }

    pub async fn update_metrics(&self, id: u64, patch: MetricsPatch) {
        let mut inner = self.inner.lock().await;
        if let Some(rec) = inner.active.get_mut(&id) {
            if patch.tokens_in.is_some() {
                rec.tokens_in = patch.tokens_in;
            }
            if patch.tokens_out.is_some() {
                rec.tokens_out = patch.tokens_out;
            }
            if patch.cached_tokens.is_some() {
                rec.cached_tokens = patch.cached_tokens;
            }
            if patch.ttft_ms.is_some() {
                rec.ttft_ms = patch.ttft_ms;
            }
            if patch.prefill_ms.is_some() {
                rec.prefill_ms = patch.prefill_ms;
            }
            if patch.decode_ms.is_some() {
                rec.decode_ms = patch.decode_ms;
            }
            if patch.decode_tok_per_sec.is_some() {
                rec.decode_tok_per_sec = patch.decode_tok_per_sec;
            }
            if patch.splash_request.is_some() {
                rec.splash_request = patch.splash_request;
            }
            if patch.effort.is_some() {
                rec.effort = patch.effort.clone();
            }
        }
    }

    pub async fn finish_request(
        &self,
        id: u64,
        status_code: Option<u16>,
        outcome_kind: &str,
        error_code: Option<String>,
        error_message: Option<String>,
    ) {
        let (record, stats_record, duration, model_key) = {
            let mut inner = self.inner.lock().await;
            let Some(rec) = inner.active.remove(&id) else {
                return;
            };
            let duration_ms = rec.started_ms.elapsed().as_millis() as f64;
            let finished_at = now_iso();
            let tokens_in = rec.tokens_in;
            let tokens_out = rec.tokens_out;
            let cached = rec.cached_tokens;
            let ttft = rec.ttft_ms;
            let prefill_tokens = tokens_in.map(|t| (t - cached.unwrap_or(0.0)).max(0.0));
            let prefill_tok_per_sec = match (
                prefill_tokens,
                prefill_ttft(prefill_tokens, rec.prefill_ms, ttft),
            ) {
                (Some(pt), Some(ms)) if pt > 0.0 && ms > 0.0 => {
                    Some(((pt / (ms / 1000.0)) * 100.0).round() / 100.0)
                }
                _ => None,
            };
            let mut decode_tok_per_sec = rec.decode_tok_per_sec;
            if decode_tok_per_sec.is_none()
                && let (Some(out), Some(ms)) = (tokens_out, rec.decode_ms)
                && out > 0.0
                && ms > 0.0
            {
                decode_tok_per_sec = Some(((out / (ms / 1000.0)) * 100.0).round() / 100.0);
            }
            let stats_record = StatRecord {
                request_id: id,
                started_at: rec.started_at.clone(),
                finished_at: finished_at.clone(),
                model: rec.model.clone(),
                upstream_model: Some(rec.upstream_model.clone()),
                method: rec.method.clone(),
                path: rec.path.clone(),
                client: rec.client.clone(),
                status_code,
                outcome: outcome_kind.to_string(),
                error_code: error_code.clone(),
                streaming: rec.streaming,
                duration_ms,
                queue_wait_ms: rec.queue_wait_ms,
                tokens_in,
                tokens_out,
                cached_tokens: cached,
                prefill_tokens,
                ttft_ms: ttft,
                prefill_tok_per_sec,
                decode_tok_per_sec,
            };
            inner
                .request_counts
                .finish(outcome_kind, duration_ms, status_code, &finished_at);
            if let Some(c) = inner.by_model_counts.get_mut(&rec.model) {
                c.finish(outcome_kind, duration_ms, status_code, &finished_at);
            }
            inner.session_records.push(stats_record.clone());
            inner.stats_store.append(&stats_record);
            if rec.generation && outcome_kind == "ok" {
                let tokens_per_second = decode_tok_per_sec;
                inner.last_generation = Some(json!({
                    "requestId": id,
                    "model": rec.model,
                    "finishedAt": stats_record.finished_at,
                    "durationMs": duration_ms,
                    "tokensIn": tokens_in,
                    "tokensOut": tokens_out,
                    "inputTokens": tokens_in,
                    "outputTokens": tokens_out,
                    "cachedTokens": cached,
                    "ttftMs": ttft,
                    "tokensPerSecond": tokens_per_second,
                }));
            }
            let model_key = rec.model.clone();
            (rec, stats_record, duration_ms, model_key)
        };
        let mut fields = Map::new();
        fields.insert("requestId".into(), json!(id));
        fields.insert("model".into(), json!(model_key));
        fields.insert("method".into(), json!(record.method));
        fields.insert("path".into(), json!(record.path));
        fields.insert("statusCode".into(), json!(stats_record.status_code));
        fields.insert("outcome".into(), json!(outcome_kind));
        fields.insert("errorCode".into(), json!(error_code));
        fields.insert("durationMs".into(), json!(duration));
        fields.insert("queueWaitMs".into(), json!(stats_record.queue_wait_ms));
        fields.insert("tokensIn".into(), json!(stats_record.tokens_in));
        fields.insert("tokensOut".into(), json!(stats_record.tokens_out));
        fields.insert("cachedTokens".into(), json!(stats_record.cached_tokens));
        fields.insert("ttftMs".into(), json!(stats_record.ttft_ms));
        fields.insert(
            "prefillTokPerSec".into(),
            json!(stats_record.prefill_tok_per_sec),
        );
        fields.insert(
            "decodeTokPerSec".into(),
            json!(stats_record.decode_tok_per_sec),
        );
        self.logger.event(
            "info",
            "request.finish",
            &format!(
                "{} {} -> {} ({}, {} ms)",
                record.method,
                record.path,
                model_key,
                stats_record
                    .status_code
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| "error".into()),
                duration as u64
            ),
            fields,
        );
        if outcome_kind == "error" {
            let mut f = Map::new();
            f.insert("requestId".into(), json!(id));
            f.insert("model".into(), json!(model_key));
            f.insert("statusCode".into(), json!(stats_record.status_code));
            f.insert("errorCode".into(), json!(error_code));
            f.insert("error".into(), json!(error_message));
            self.logger.warn(
                "request.error",
                &format!(
                    "{} {} -> {}: {}",
                    record.method,
                    record.path,
                    model_key,
                    error_message.unwrap_or_else(|| "error".into())
                ),
                f,
            );
        } else if outcome_kind == "aborted" {
            let mut f = Map::new();
            f.insert("requestId".into(), json!(id));
            f.insert("model".into(), json!(model_key));
            f.insert("durationMs".into(), json!(duration));
            self.logger.warn(
                "request.aborted",
                &format!(
                    "{} {} -> {} abgebrochen",
                    record.method, record.path, model_key
                ),
                f,
            );
        }
    }

    pub async fn splash_log_snapshot(&self, after: u64, limit: usize) -> Value {
        let inner = self.inner.lock().await;
        let log = &inner.splash_log;
        let mut out = Vec::new();
        for entry in &log.lines {
            if entry.seq <= after {
                continue;
            }
            out.push(json!({"seq": entry.seq, "ts": entry.ts, "line": entry.line}));
            if out.len() >= limit {
                break;
            }
        }
        let next_after = out
            .last()
            .and_then(|v| v.get("seq"))
            .and_then(|v| v.as_u64())
            .unwrap_or(after);
        json!({
            "instanceId": log.instance_id,
            "model": log.model,
            "modelId": log.model_id,
            "seq": log.seq,
            "total": log.lines.len(),
            "truncated": log.truncated,
            "droppedLines": log.dropped_lines,
            "after": after,
            "nextAfter": next_after,
            "hasMore": !out.is_empty() && next_after < log.seq,
            "lines": out,
        })
    }

    pub async fn stats_snapshot(&self, range: &str) -> Value {
        let inner = self.inner.lock().await;
        let mut by_model = Map::new();
        for (name, counter) in &inner.by_model_counts {
            by_model.insert(name.clone(), counter.to_json());
        }
        let session = summarize_records(&inner.session_records, "session", None);
        let overall = inner.stats_store.summarize(range);
        let history: Vec<Value> = inner
            .model_history
            .iter()
            .rev()
            .map(|h| {
                json!({
                    "model": self.cfg.models[h.model_key].name,
                    "upstreamModel": self.cfg.models[h.model_key].id,
                    "startedAt": h.started_at,
                    "readyAt": h.ready_at,
                    "durationMs": h.duration_ms,
                    "outcome": h.outcome,
                    "error": h.error,
                })
            })
            .collect();
        json!({
            "requests": inner.request_counts.to_json(),
            "byModel": Value::Object(by_model),
            "lastGeneration": inner.last_generation,
            "modelStarts": history,
            "session": session,
            "overall": overall,
        })
    }

    pub async fn model_entries(&self, live: Option<&Value>) -> Vec<Value> {
        let inner = self.inner.lock().await;
        let mut configured = HashSet::new();
        let mut out = Vec::new();
        for m in &self.cfg.models {
            configured.insert(m.name.clone());
            configured.insert(m.id.clone());
            for a in &m.aliases {
                configured.insert(a.clone());
            }
            let current = inner.current_model == Some(m.key);
            let last = inner
                .model_history
                .iter()
                .rev()
                .find(|h| h.model_key == m.key);
            let state = if current {
                match inner.phase {
                    Phase::Ready => "ready",
                    Phase::Starting => "starting",
                    Phase::Stopping => "stopping",
                    Phase::Failed => "failed",
                    Phase::Stopped => "not_loaded",
                }
            } else if last.map(|h| h.outcome == "failed").unwrap_or(false) {
                "failed"
            } else {
                "not_loaded"
            };
            let last_error = if state == "failed" {
                if current {
                    inner.error.clone()
                } else {
                    last.and_then(|h| h.error.clone())
                }
            } else {
                None
            };
            let mut entry = json!({
                "id": m.name,
                "object": "model",
                "created": m.created,
                "owned_by": "freeside",
                "name": m.name,
                "upstreamId": m.id,
                "aliases": m.aliases,
                "lora": m.lora(),
                "configured": true,
                "active": current && inner.phase == Phase::Ready,
                "current": current,
                "default": m.key == self.cfg.default_model,
                "state": state,
                "readyAt": if current { inner.ready_at.clone() } else { last.and_then(|h| h.ready_at.clone()) },
                "lastError": last_error,
            });
            // Merge live metadata for the loaded model from Splash.
            if current
                && inner.phase == Phase::Ready
                && let Some(live_data) = live.and_then(|v| v.get("data")).and_then(|v| v.as_array())
                && let Some(live_entry) = live_data.iter().find(|e| {
                    e.get("id")
                        .and_then(|v| v.as_str())
                        .map(|id| id == m.name || m.aliases.iter().any(|a| a == id))
                        .unwrap_or(false)
                })
                && let (Some(dst), Some(src)) = (entry.as_object_mut(), live_entry.as_object())
            {
                for (k, v) in src {
                    if k != "id" && k != "object" {
                        dst.insert(k.clone(), v.clone());
                    }
                }
            }
            out.push(entry);
        }
        if let Some(live_data) = live.and_then(|v| v.get("data")).and_then(|v| v.as_array()) {
            for e in live_data {
                if let Some(id) = e.get("id").and_then(|v| v.as_str())
                    && !configured.contains(id)
                {
                    out.push(json!({
                        "id": id,
                        "object": "model",
                        "created": e.get("created").cloned().unwrap_or(json!(0)),
                        "owned_by": e.get("owned_by").cloned().unwrap_or(json!("freeside")),
                        "configured": false,
                        "aliases": [],
                        "lora": null,
                        "active": false,
                        "current": false,
                        "default": false,
                        "state": "ready",
                        "readyAt": null,
                        "lastError": null,
                    }));
                }
            }
        }
        out
    }

    pub async fn model_entries_for_http(&self) -> Vec<Value> {
        let live = self.fetch_upstream_models().await;
        self.model_entries(live.as_ref()).await
    }

    pub async fn fetch_upstream_models(&self) -> Option<Value> {
        let ready = {
            let inner = self.inner.lock().await;
            inner.phase == Phase::Ready && inner.pid.is_some()
        };
        if !ready {
            return None;
        }
        let url = format!("http://127.0.0.1:{}/v1/models", self.cfg.splash.port);
        let mut req = self.client.get(url).timeout(Duration::from_millis(1500));
        if let Some(key) = &self.cfg.splash.api_key {
            req = req.bearer_auth(key);
        }
        match req.send().await {
            Ok(r) if r.status().is_success() => r.json::<Value>().await.ok(),
            _ => None,
        }
    }

    pub async fn upstream_status(&self) -> Option<Value> {
        let ready = {
            let inner = self.inner.lock().await;
            inner.phase == Phase::Ready && inner.pid.is_some()
        };
        if !ready {
            return None;
        }
        let url = format!("http://127.0.0.1:{}/status", self.cfg.splash.port);
        let mut req = self.client.get(url).timeout(Duration::from_millis(1500));
        if let Some(key) = &self.cfg.splash.api_key {
            req = req.bearer_auth(key);
        }
        match req.send().await {
            Ok(r) if r.status().is_success() => r.json::<Value>().await.ok(),
            _ => None,
        }
    }

    async fn sample_memory(&self) {
        let ready = {
            let inner = self.inner.lock().await;
            inner.phase == Phase::Ready && inner.pid.is_some()
        };
        if !ready {
            return;
        }
        let url = format!("http://127.0.0.1:{}/status", self.cfg.splash.port);
        let mut req = self.client.get(url).timeout(Duration::from_millis(1500));
        if let Some(key) = &self.cfg.splash.api_key {
            req = req.bearer_auth(key);
        }
        let Ok(resp) = req.send().await else { return };
        if !resp.status().is_success() {
            return;
        }
        let Ok(u) = resp.json::<Value>().await else {
            return;
        };
        let model = {
            let inner = self.inner.lock().await;
            inner.current_model.map(|k| self.cfg.models[k].name.clone())
        };
        let sample = json!({
            "ts": now_iso(),
            "model": model,
            "currentBytes": u.pointer("/memory_actual/current_bytes").and_then(|v| v.as_f64()),
            "peakBytes": u.pointer("/memory_actual/peak_bytes").and_then(|v| v.as_f64()),
            "allocatedBytes": u.pointer("/memory_actual/allocated_bytes").and_then(|v| v.as_f64()),
            "kvActiveBytes": u.pointer("/kv/active_bytes").and_then(|v| v.as_f64()),
            "kvAllocatedBytes": u.pointer("/kv/allocated_bytes").and_then(|v| v.as_f64()),
            "physicalMemoryBytes": u.pointer("/memory_plan/device/physical_memory_bytes").and_then(|v| v.as_f64()),
            "recommendedMaxBytes": u.pointer("/memory_plan/device/recommended_max_working_set_bytes").and_then(|v| v.as_f64()),
            "memoryPressure": u.get("memory_pressure").and_then(|v| v.as_str()),
            "splashFootprintBytes": u.pointer("/memory_governor/host_telemetry/phys_footprint_bytes").and_then(|v| v.as_f64()),
            "host": sample_host_memory(),
        });
        let mut inner = self.inner.lock().await;
        inner.memory_samples.push_back(sample);
        while inner.memory_samples.len() > 600 {
            inner.memory_samples.pop_front();
        }
    }

    pub async fn status_snapshot(&self, range: &str) -> Value {
        let phase;
        let current_model;
        let last_model;
        let pid;
        let error;
        let started_at;
        let ready_at;
        let last_switch_ms;
        let pending_switch;
        let shutting_down;
        let active_json: Vec<Value>;
        let queue_json: Vec<Value>;
        let active_count: usize;
        let memory_samples: Vec<Value>;
        let downloads: Vec<Value>;
        let loading_progress: Option<Value>;
        {
            let inner = self.inner.lock().await;
            let now = Instant::now();
            active_json = inner
                .active
                .values()
                .map(|r| {
                    json!({
                        "id": r.id,
                        "splashRequest": r.splash_request,
                        "method": r.method,
                        "path": r.path,
                        "model": r.model,
                        "upstreamModel": r.upstream_model,
                        "client": r.client,
                        "startedAt": r.started_at,
                        "durationMs": now.duration_since(r.started_ms).as_millis() as u64,
                        "tokensIn": r.tokens_in,
                        "cachedTokens": r.cached_tokens,
                        "effort": r.effort,
                    })
                })
                .collect();
            active_count = inner.active.len();
            let queue = self.queue.lock().await;
            let mut groups: BTreeMap<String, (u64, u64)> = BTreeMap::new();
            let qnow = Instant::now();
            for w in queue.iter() {
                if w.tx.is_closed() {
                    continue;
                }
                let name = self.cfg.models[w.model].name.clone();
                let e = groups.entry(name).or_insert((0, 0));
                e.0 += 1;
                e.1 =
                    e.1.max(qnow.duration_since(w.created_at).as_millis() as u64);
            }
            queue_json = groups
                .into_iter()
                .map(|(model, (count, oldest))| json!({"model": model, "count": count, "oldestWaitMs": oldest}))
                .collect();
            phase = inner.phase;
            current_model = inner.current_model;
            last_model = inner.last_model;
            pid = inner.pid;
            error = inner.error.clone();
            started_at = inner.started_at.clone();
            ready_at = inner.ready_at.clone();
            last_switch_ms = inner.last_switch_ms;
            pending_switch = inner.pending_switch.clone();
            shutting_down = inner.shutting_down;
            memory_samples = inner.memory_samples.iter().cloned().collect();
            downloads = inner.downloads.values().cloned().collect();
            loading_progress = inner.loading_progress.clone();
        }
        let recent_output: Vec<Value> = {
            let log = self.splash_log_snapshot(0, 50).await;
            log.get("lines")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default()
        };
        let current_name = current_model.map(|k| self.cfg.models[k].name.clone());
        let last_name = last_model.map(|k| self.cfg.models[k].name.clone());
        let upstream_model_id = current_model.map(|k| self.cfg.models[k].id.clone());
        let default_name = self.cfg.models[self.cfg.default_model].name.clone();
        let loading = loading_progress.map(|mut l| {
            if let Some(obj) = l.as_object_mut() {
                obj.insert("model".into(), json!(current_name));
                obj.insert("upstreamModel".into(), json!(upstream_model_id));
            }
            l
        });
        let queued_requests: u64 = queue_json
            .iter()
            .filter_map(|q| q.get("count").and_then(|v| v.as_u64()))
            .sum();
        let memory = json!({
            "intervalMs": 3000,
            "maxSamples": 600,
            "samples": memory_samples,
        });
        let live = self.fetch_upstream_models().await;
        let models = self.model_entries(live.as_ref()).await;
        let status_models: Vec<Value> = models
            .iter()
            .map(|m| {
                json!({
                    "name": m.get("name").cloned().unwrap_or_else(|| m.get("id").cloned().unwrap_or(Value::Null)),
                    "id": m.get("upstreamId").cloned().unwrap_or_else(|| m.get("id").cloned().unwrap_or(Value::Null)),
                    "aliases": m.get("aliases").cloned().unwrap_or(json!([])),
                    "lora": m.get("lora").cloned().unwrap_or(Value::Null),
                    "active": m.get("active").cloned().unwrap_or(json!(false)),
                    "current": m.get("current").cloned().unwrap_or(json!(false)),
                    "default": m.get("default").cloned().unwrap_or(json!(false)),
                    "configured": m.get("configured").cloned().unwrap_or(json!(true)),
                    "state": m.get("state").cloned().unwrap_or(json!("not_loaded")),
                    "readyAt": m.get("readyAt").cloned().unwrap_or(Value::Null),
                    "lastError": m.get("lastError").cloned().unwrap_or(Value::Null),
                })
            })
            .collect();
        let stats = self.stats_snapshot(range).await;
        let upstream = self.upstream_status().await;
        let uptime_ms = self.proxy_started_instant.elapsed().as_millis() as u64;
        let proxy = json!({
            "version": env!("CARGO_PKG_VERSION"),
            "listen": format!("{}:{}", self.cfg.listen.host, self.cfg.listen.port),
            "phase": phase.as_str(),
            "model": current_name.clone(),
            "currentModel": current_name,
            "lastModel": last_name,
            "upstreamModel": upstream_model_id,
            "defaultModel": default_name,
            "pid": pid,
            "error": error,
            "startedAt": started_at,
            "readyAt": ready_at,
            "lastSwitchMs": last_switch_ms,
            "pendingSwitch": pending_switch,
            "switching": pending_switch.is_some(),
            "shuttingDown": shutting_down,
            "activeRequests": active_count,
            "queuedRequests": queued_requests,
            "active": active_json,
            "queued": queue_json,
            "downloads": downloads,
            "loading": loading,
            "recentOutput": recent_output,
            "proxyStartedAt": self.proxy_started_at,
            "uptimeMs": uptime_ms,
            "models": status_models,
            "memory": memory,
            "stats": stats,
        });
        json!({
            "proxy": proxy,
            "upstream": upstream,
            "models": models,
            "memory": memory,
            "stats": stats,
            "splashLog": self.splash_log_snapshot(0, 200).await,
        })
    }
}

fn prefill_ttft(
    prefill_tokens: Option<f64>,
    prefill_ms: Option<f64>,
    ttft: Option<f64>,
) -> Option<f64> {
    if let Some(ms) = prefill_ms
        && ms > 0.0
    {
        return Some(ms);
    }
    if prefill_tokens.unwrap_or(0.0) > 0.0 {
        ttft
    } else {
        None
    }
}

fn write_state(path: &Path, value: Value) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
    fs::write(&tmp, serde_json::to_vec_pretty(&value).unwrap_or_default())?;
    fs::rename(tmp, path)
}

fn is_alive(pid: i32) -> bool {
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

fn process_command_line(pid: i32) -> Option<String> {
    let out = std::process::Command::new("ps")
        .args(["-ww", "-p", &pid.to_string(), "-o", "command="])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn process_group_id(pid: i32) -> Option<i32> {
    let out = std::process::Command::new("ps")
        .args(["-p", &pid.to_string(), "-o", "pgid="])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8_lossy(&out.stdout).trim().parse().ok()
}

fn sample_host_memory() -> Option<Value> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    let out = std::process::Command::new("vm_stat").output().ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let page_size: u64 = text
        .lines()
        .find_map(|l| l.split("page size of").nth(1))
        .and_then(|r| r.split_whitespace().next())
        .and_then(|n| n.parse().ok())?;
    let pages = |label: &str| -> Option<u64> {
        let re = format!("{label}:");
        text.lines().find_map(|l| {
            if l.starts_with(&re) {
                l[re.len()..]
                    .trim()
                    .trim_end_matches('.')
                    .parse::<u64>()
                    .ok()
                    .map(|p| p * page_size)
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

fn observe_splash_line(inner: &mut Inner, line: &str) {
    // "Warming up · 3 of 10 steps"
    if let Some(rest) = line.strip_prefix("Warming up · ") {
        let parts: Vec<&str> = rest.split_whitespace().collect();
        if parts.len() >= 3
            && let (Ok(step), Ok(total)) = (parts[0].parse::<u64>(), parts[2].parse::<u64>())
        {
            inner.loading_progress =
                Some(json!({"stage": "warming_up", "step": step, "totalSteps": total}));
        }
    }
    // "Downloading repo: 0.50 of 2.00 GB (25%)"
    if let Some(rest) = line.strip_prefix("Downloading ")
        && let Some((repo, tail)) = rest.split_once(": ")
    {
        let nums: Vec<&str> = tail
            .split_whitespace()
            .filter(|s| s.chars().all(|c| c.is_ascii_digit() || c == '.'))
            .collect();
        if nums.len() >= 2
            && let (Ok(done), Ok(total)) = (nums[0].parse::<f64>(), nums[1].parse::<f64>())
        {
            let percent = tail
                .rfind('(')
                .and_then(|i| tail[i + 1..].split('%').next())
                .and_then(|s| s.parse::<f64>().ok())
                .unwrap_or(0.0);
            inner.downloads.insert(
                repo.to_string(),
                json!({
                    "repo": repo,
                    "state": if percent >= 100.0 { "done" } else { "downloading" },
                    "doneBytes": (done * 1e9).round(),
                    "totalBytes": (total * 1e9).round(),
                    "percent": percent,
                    "updatedAt": now_iso(),
                }),
            );
        }
    }
    if line.starts_with("Ready") {
        inner.loading_progress = None;
    }
}
