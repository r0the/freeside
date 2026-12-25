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
pub enum AvailabilityState {
    Unknown,
    Checking,
    Available,
    Missing,
    Downloading,
    Finalizing,
    Cancelling,
    Failed,
}

impl AvailabilityState {
    pub fn as_str(&self) -> &'static str {
        match self {
            AvailabilityState::Unknown => "unknown",
            AvailabilityState::Checking => "checking",
            AvailabilityState::Available => "available",
            AvailabilityState::Missing => "missing",
            AvailabilityState::Downloading => "downloading",
            AvailabilityState::Finalizing => "finalizing",
            AvailabilityState::Cancelling => "cancelling",
            AvailabilityState::Failed => "failed",
        }
    }
}

#[derive(Debug, Clone)]
struct DownloadProgress {
    done_bytes: f64,
    total_bytes: Option<f64>,
    percent: Option<f64>,
    bytes_per_second: Option<f64>,
    eta_seconds: Option<f64>,
    updated_at: String,
    updated_instant: Instant,
}

impl DownloadProgress {
    fn initial() -> Self {
        Self {
            done_bytes: 0.0,
            total_bytes: None,
            percent: None,
            bytes_per_second: None,
            eta_seconds: None,
            updated_at: now_iso(),
            updated_instant: Instant::now(),
        }
    }
}

#[derive(Debug, Clone)]
struct ModelAvailability {
    state: AvailabilityState,
    error: Option<String>,
    progress: Option<DownloadProgress>,
    loading_started: bool,
    updated_at: String,
}

impl ModelAvailability {
    fn unknown() -> Self {
        Self {
            state: AvailabilityState::Unknown,
            error: None,
            progress: None,
            loading_started: false,
            updated_at: now_iso(),
        }
    }

    fn as_json(&self) -> Value {
        let progress = self.progress.as_ref().map(|p| {
            let percent = p.percent.or_else(|| {
                p.total_bytes
                    .filter(|t| *t > 0.0)
                    .map(|t| (p.done_bytes / t * 100.0).clamp(0.0, 100.0))
            });
            json!({
                "doneBytes": p.done_bytes.round(),
                "totalBytes": p.total_bytes.map(|v| v.round()),
                "percent": percent,
                "bytesPerSecond": p.bytes_per_second,
                "etaSeconds": p.eta_seconds,
                "updatedAt": p.updated_at,
            })
        });
        json!({
            "state": self.state.as_str(),
            "localAvailable": self.state == AvailabilityState::Available,
            "error": self.error,
            "updatedAt": self.updated_at,
            "download": progress,
        })
    }
}

struct ActiveDownload {
    model_key: usize,
    cancel: Option<oneshot::Sender<()>>,
    handle: Option<tokio::task::JoinHandle<()>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PrepMode {
    /// Check local cache only; never download.
    CheckOnly,
    /// Check local cache first; download only if the model is missing.
    CheckThenDownload,
    /// The model is already known to be missing; download directly.
    Download,
}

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
    availability: Vec<ModelAvailability>,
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
    download_job: Mutex<Option<ActiveDownload>>,
    operation_lock: Arc<Mutex<()>>,
}

impl Manager {
    pub async fn new(cfg: Arc<Config>, logger: Logger) -> Arc<Self> {
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .expect("http client");
        let stats_store = StatsStore::load(Some(cfg.splash.stats_file.clone()));
        let availability = (0..cfg.models.len())
            .map(|_| ModelAvailability::unknown())
            .collect();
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
                availability,
                stats_store,
            }),
            queue: Mutex::new(VecDeque::new()),
            wake: Notify::new(),
            lease_notify: Notify::new(),
            active_count: AtomicUsize::new(0),
            child: Mutex::new(None),
            download_job: Mutex::new(None),
            operation_lock: Arc::new(Mutex::new(())),
        });
        mgr.cleanup_stale().await;
        let scheduler_mgr = mgr.clone();
        tokio::spawn(async move {
            scheduler_mgr.scheduler_loop().await;
        });
        let startup_check_mgr = mgr.clone();
        tokio::spawn(async move {
            startup_check_mgr.startup_check_loop().await;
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
                    // Fail waiting entries for this model, but leave entries
                    // for other models queued.
                    let mut failed = Vec::new();
                    {
                        let mut q = self.queue.lock().await;
                        let mut keep = VecDeque::new();
                        while let Some(e) = q.pop_front() {
                            if e.model == front_model {
                                failed.push(e);
                            } else {
                                keep.push_back(e);
                            }
                        }
                        *q = keep;
                    }
                    for e in failed {
                        let _ = e.tx.send(Err(err.clone()));
                    }
                    self.wake.notify_one();
                }
            }
        }
    }

    async fn is_shutting_down(&self) -> bool {
        self.inner.lock().await.shutting_down
    }

    async fn switch_to(self: &Arc<Self>, target: usize) -> Result<(), ApiError> {
        loop {
            let state = {
                let inner = self.inner.lock().await;
                inner
                    .availability
                    .get(target)
                    .map(|a| a.state)
                    .unwrap_or(AvailabilityState::Unknown)
            };
            if state != AvailabilityState::Checking {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let _operation = self.operation_lock.clone().lock_owned().await;
        if let Some(err) = self.model_unavailable_error(target).await {
            return Err(err);
        }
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
                if let Some(err) = self.model_unavailable_error(target).await {
                    self.logger.event(
                        "info",
                        "model.switch.unavailable",
                        &format!(
                            "Model {} was not started: not available locally or still downloading",
                            self.cfg.models[target].name
                        ),
                        Logger::with_fields(vec![
                            ("model", json!(self.cfg.models[target].name)),
                            ("upstreamModel", json!(self.cfg.models[target].id)),
                        ]),
                    );
                    Err(err)
                } else {
                    self.logger.error(
                        "model.switch.failed",
                        &format!("Model switch failed: {message}"),
                        Map::new(),
                    );
                    Err(ApiError::engine_failed(message))
                }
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
            let mut inner = self.inner.lock().await;
            inner.phase = Phase::Stopped;
            inner.current_model = None;
            inner.pid = None;
            inner.ready_at = None;
            inner.loading_progress = None;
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
            inner.current_model = None;
            inner.ready_at = None;
            inner.loading_progress = None;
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
            "--offline".into(),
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
                            // Give the stderr reader a moment to deliver the
                            // final error line before classifying the failure.
                            for _ in 0..10 {
                                let saw_missing = {
                                    let inner = self.inner.lock().await;
                                    inner
                                        .splash_log
                                        .lines
                                        .iter()
                                        .rev()
                                        .take(80)
                                        .any(|l| line_indicates_missing_model(&l.line))
                                };
                                if saw_missing {
                                    break;
                                }
                                tokio::time::sleep(Duration::from_millis(15)).await;
                            }
                            let tail = self.splash_log_tail(6).await;
                            let msg = if tail.is_empty() {
                                format!("Splash exited during startup ({status})")
                            } else {
                                format!(
                                    "Splash exited during startup ({status}) | last output: {tail}"
                                )
                            };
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
                let tail = self.splash_log_tail(6).await;
                let base = format!(
                    "Splash did not become ready in time ({} min)",
                    self.cfg.splash.start_timeout_ms / 60_000
                );
                let msg = if tail.is_empty() {
                    base
                } else {
                    format!("{base} | last output: {tail}")
                };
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
            if let Some(av) = inner.availability.get_mut(model_key) {
                av.state = AvailabilityState::Available;
                av.error = None;
                av.updated_at = now_iso();
                av.progress = None;
            }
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
        self.spawn_child_monitor(instance_id);
        Ok(())
    }

    fn spawn_child_monitor(self: &Arc<Self>, instance_id: u64) {
        let mgr = self.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_millis(150)).await;
                let exited = {
                    let mut guard = mgr.child.lock().await;
                    let Some(child) = guard.as_mut() else {
                        return;
                    };
                    {
                        let inner = mgr.inner.lock().await;
                        if inner.instance_seq != instance_id
                            || inner.shutting_down
                            || inner.phase != Phase::Ready
                        {
                            return;
                        }
                    }
                    let pid = child.id();
                    match child.try_wait() {
                        Ok(Some(status)) => {
                            let _ = guard.take();
                            Some((pid, status.to_string()))
                        }
                        Ok(None) => None,
                        Err(e) => {
                            let _ = guard.take();
                            Some((pid, format!("could not read process status: {e}")))
                        }
                    }
                };
                if let Some((pid, detail)) = exited {
                    mgr.handle_unexpected_child_exit(instance_id, pid, &detail)
                        .await;
                    return;
                }
            }
        });
    }

    async fn handle_unexpected_child_exit(&self, instance_id: u64, pid: Option<u32>, detail: &str) {
        let (model_name, upstream_model) = {
            let mut inner = self.inner.lock().await;
            if inner.instance_seq != instance_id
                || inner.shutting_down
                || inner.phase != Phase::Ready
            {
                return;
            }
            let current = inner.current_model;
            inner.phase = Phase::Failed;
            inner.current_model = None;
            inner.pid = None;
            inner.ready_at = None;
            inner.loading_progress = None;
            let msg = format!(
                "Splash{} was unexpectedly terminated ({detail})",
                pid.map(|p| format!(" (PID {p})")).unwrap_or_default()
            );
            inner.error = Some(msg.clone());
            (
                current.map(|k| self.cfg.models[k].name.clone()),
                current.map(|k| self.cfg.models[k].id.clone()),
            )
        };
        let _ = fs::remove_file(&self.cfg.splash.state_file);
        self.logger.error(
            "model.crashed",
            &format!(
                "Splash{} for {} was unexpectedly terminated ({detail})",
                pid.map(|p| format!(" (PID {p})")).unwrap_or_default(),
                model_name.as_deref().unwrap_or("unknown model")
            ),
            Logger::with_fields(vec![
                ("model", json!(model_name)),
                ("upstreamModel", json!(upstream_model)),
                ("pid", json!(pid)),
                ("detail", json!(detail)),
            ]),
        );
    }

    async fn mark_start_failed(&self, model_key: usize, message: &str, started: Instant) {
        let elapsed = started.elapsed().as_millis() as u64;
        let missing = {
            let mut inner = self.inner.lock().await;
            let missing = inner
                .splash_log
                .lines
                .iter()
                .rev()
                .take(80)
                .any(|l| line_indicates_missing_model(&l.line));
            if missing {
                if let Some(av) = inner.availability.get_mut(model_key) {
                    av.state = AvailabilityState::Missing;
                    av.error = None;
                    av.updated_at = now_iso();
                    av.progress = None;
                }
                // A missing local model is a normal availability state, not a
                // proxy failure. Keep it out of the global error banner.
                inner.phase = Phase::Stopped;
                inner.error = None;
            } else {
                // A missing model is handled above; any other start failure
                // may be transient. Do not leave a stale `Available` state
                // behind, but keep the model retryable on the next request.
                if let Some(av) = inner.availability.get_mut(model_key) {
                    av.state = AvailabilityState::Unknown;
                    av.error = Some(message.to_string());
                    av.progress = None;
                    av.loading_started = false;
                    av.updated_at = now_iso();
                }
                inner.phase = Phase::Failed;
                inner.error = Some(message.to_string());
            }
            inner.current_model = None;
            inner.pid = None;
            inner.ready_at = None;
            inner.loading_progress = None;
            let started_at = inner.started_at.clone();
            inner.model_history.push_back(ModelHistoryEntry {
                model_key,
                started_at,
                ready_at: None,
                duration_ms: elapsed,
                outcome: if missing { "not_available" } else { "failed" }.into(),
                error: if missing {
                    None
                } else {
                    Some(message.to_string())
                },
            });
            while inner.model_history.len() > 20 {
                inner.model_history.pop_front();
            }
            missing
        };
        let model = &self.cfg.models[model_key];
        if missing {
            self.logger.event(
                "info",
                "model.local.missing",
                &format!(
                    "Model {} is not available locally (not downloaded); start the download on the status page",
                    model.name
                ),
                Logger::with_fields(vec![
                    ("model", json!(model.name)),
                    ("upstreamModel", json!(model.id)),
                    ("durationMs", json!(elapsed)),
                ]),
            );
        } else {
            self.logger.error(
                "model.start_failed",
                &format!("Model start failed: {message}"),
                Logger::with_fields(vec![
                    ("model", json!(model.name)),
                    ("durationMs", json!(elapsed)),
                ]),
            );
        }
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

    async fn splash_log_tail(&self, max_lines: usize) -> String {
        let inner = self.inner.lock().await;
        let mut lines: Vec<String> = inner
            .splash_log
            .lines
            .iter()
            .rev()
            .take(max_lines)
            .map(|l| l.line.clone())
            .collect();
        lines.reverse();
        lines.join(" / ")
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
        let job = self.download_job.lock().await.take();
        if let Some(mut job) = job {
            if let Some(tx) = job.cancel.take() {
                let _ = tx.send(());
            }
            if let Some(handle) = job.handle.take() {
                let _ = tokio::time::timeout(Duration::from_secs(10), handle).await;
            }
        }
        self.stop_current().await;
        let _ = fs::remove_file(&self.cfg.splash.state_file);
        self.logger.info("proxy.stop", "Freeside gestoppt");
    }

    pub async fn phase(&self) -> Phase {
        self.inner.lock().await.phase
    }

    pub async fn model_unavailable_error(&self, model_key: usize) -> Option<ApiError> {
        let inner = self.inner.lock().await;
        let av = inner.availability.get(model_key)?;
        let name = &self.cfg.models[model_key].name;
        let detail = match av.state {
            AvailabilityState::Unknown | AvailabilityState::Available => return None,
            AvailabilityState::Checking => "Its local availability is being checked.".to_string(),
            AvailabilityState::Missing => {
                "It is not available locally. Start the download on the Freeside status page."
                    .to_string()
            }
            AvailabilityState::Downloading => {
                let pct = av
                    .progress
                    .as_ref()
                    .and_then(|p| p.percent)
                    .map(|p| format!(" ({p:.0}%)"))
                    .unwrap_or_default();
                format!("It is being downloaded{pct}. Check the Freeside status page.")
            }
            AvailabilityState::Finalizing => {
                "The download is complete and the model is being finalized.".to_string()
            }
            AvailabilityState::Cancelling => "The download is being cancelled.".to_string(),
            AvailabilityState::Failed => {
                format!(
                    "The last local preparation failed: {}. Retry it on the Freeside status page.",
                    av.error.as_deref().unwrap_or("unknown error")
                )
            }
        };
        // 409 is intentional: a 5xx response makes common OpenAI clients retry
        // automatically, which looks like a hanging request to the user.
        Some(ApiError::new(
            409,
            "model_not_available",
            format!("Model {name} is not available. {detail}"),
        ))
    }

    pub async fn start_download(self: &Arc<Self>, model_key: usize) -> Result<Value, ApiError> {
        let mut job_slot = self.download_job.lock().await;
        if let Some(job) = job_slot.as_ref() {
            return Err(ApiError::new(
                409,
                "download_in_progress",
                format!(
                    "A download for {} is already in progress",
                    self.cfg.models[job.model_key].name
                ),
            ));
        }
        let prep_mode = {
            let mut inner = self.inner.lock().await;
            if inner.shutting_down {
                return Err(ApiError::new(
                    503,
                    "shutting_down",
                    "freeside is shutting down",
                ));
            }
            let Some(av) = inner.availability.get_mut(model_key) else {
                return Err(ApiError::new(500, "internal_error", "unknown model"));
            };
            let check_first = av.state == AvailabilityState::Unknown;
            let prep_mode = if check_first {
                PrepMode::CheckThenDownload
            } else {
                PrepMode::Download
            };
            match av.state {
                AvailabilityState::Available => {
                    return Err(ApiError::new(
                        409,
                        "already_available",
                        format!(
                            "{} is already available locally",
                            self.cfg.models[model_key].name
                        ),
                    ));
                }
                AvailabilityState::Checking
                | AvailabilityState::Downloading
                | AvailabilityState::Finalizing
                | AvailabilityState::Cancelling => {
                    return Err(ApiError::new(
                        409,
                        "download_in_progress",
                        format!(
                            "{} is already being downloaded or checked",
                            self.cfg.models[model_key].name
                        ),
                    ));
                }
                _ => {}
            }
            av.state = if check_first {
                AvailabilityState::Checking
            } else {
                AvailabilityState::Downloading
            };
            av.error = None;
            av.progress = if check_first {
                None
            } else {
                Some(DownloadProgress::initial())
            };
            av.loading_started = false;
            av.updated_at = now_iso();
            // A previous offline start failure is no longer the current
            // proxy error once the user starts the download.
            if inner.phase == Phase::Failed {
                inner.phase = Phase::Stopped;
                inner.error = None;
            }
            prep_mode
        };
        let (tx, rx) = oneshot::channel();
        *job_slot = Some(ActiveDownload {
            model_key,
            cancel: Some(tx),
            handle: None,
        });
        let availability = {
            let inner = self.inner.lock().await;
            inner
                .availability
                .get(model_key)
                .map(ModelAvailability::as_json)
                .unwrap_or(Value::Null)
        };
        self.logger.event(
            "info",
            "model.download.start",
            &format!(
                "Starting background preparation for {}",
                self.cfg.models[model_key].name
            ),
            Logger::with_fields(vec![
                ("model", json!(self.cfg.models[model_key].name)),
                ("upstreamModel", json!(self.cfg.models[model_key].id)),
            ]),
        );
        let mgr = self.clone();
        let handle = tokio::spawn(async move {
            run_prep_process(mgr, model_key, rx, prep_mode).await;
        });
        if let Some(job) = job_slot.as_mut() {
            job.handle = Some(handle);
        }
        Ok(json!({
            "object": "proxy.download",
            "model": self.cfg.models[model_key].name,
            "availability": availability,
        }))
    }

    async fn start_check_only(self: &Arc<Self>, model_key: usize) -> bool {
        let mut job_slot = self.download_job.lock().await;
        if job_slot.is_some() {
            return false;
        }
        {
            let mut inner = self.inner.lock().await;
            if inner.shutting_down || inner.phase != Phase::Stopped {
                return false;
            }
            let Some(av) = inner.availability.get_mut(model_key) else {
                return false;
            };
            if av.state != AvailabilityState::Unknown {
                return false;
            }
            av.state = AvailabilityState::Checking;
            av.error = None;
            av.progress = None;
            av.loading_started = false;
            av.updated_at = now_iso();
        }
        let (tx, rx) = oneshot::channel();
        *job_slot = Some(ActiveDownload {
            model_key,
            cancel: Some(tx),
            handle: None,
        });
        self.logger.event(
            "info",
            "model.local.check",
            &format!(
                "Checking whether {} is available locally at startup",
                self.cfg.models[model_key].name
            ),
            Logger::with_fields(vec![("model", json!(self.cfg.models[model_key].name))]),
        );
        let mgr = self.clone();
        let handle = tokio::spawn(async move {
            run_prep_process(mgr, model_key, rx, PrepMode::CheckOnly).await;
        });
        if let Some(job) = job_slot.as_mut() {
            job.handle = Some(handle);
        }
        true
    }

    async fn startup_check_loop(self: Arc<Self>) {
        tokio::time::sleep(Duration::from_millis(500)).await;
        for model_key in 0..self.cfg.models.len() {
            loop {
                if self.is_shutting_down().await || self.phase().await != Phase::Stopped {
                    return;
                }
                let state = {
                    let inner = self.inner.lock().await;
                    inner
                        .availability
                        .get(model_key)
                        .map(|a| a.state)
                        .unwrap_or(AvailabilityState::Unknown)
                };
                if state != AvailabilityState::Unknown {
                    break;
                }
                if self.start_check_only(model_key).await {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
            loop {
                tokio::time::sleep(Duration::from_millis(100)).await;
                let state = {
                    let inner = self.inner.lock().await;
                    inner
                        .availability
                        .get(model_key)
                        .map(|a| a.state)
                        .unwrap_or(AvailabilityState::Unknown)
                };
                if state != AvailabilityState::Checking {
                    break;
                }
            }
        }
    }

    pub async fn cancel_download(&self, model_key: usize) -> Result<Value, ApiError> {
        let mut slot = self.download_job.lock().await;
        let Some(job) = slot.as_mut() else {
            return Ok(json!({
                "object": "proxy.download.cancel",
                "model": self.cfg.models[model_key].name,
                "status": "not_running",
            }));
        };
        if job.model_key != model_key {
            return Err(ApiError::new(
                409,
                "different_download",
                format!(
                    "A download for {} is currently running",
                    self.cfg.models[job.model_key].name
                ),
            ));
        }
        let previous_state = {
            let mut inner = self.inner.lock().await;
            let Some(av) = inner.availability.get_mut(model_key) else {
                return Err(ApiError::new(500, "internal_error", "unknown model"));
            };
            match av.state {
                AvailabilityState::Cancelling => {
                    return Ok(json!({
                        "object": "proxy.download.cancel",
                        "model": self.cfg.models[model_key].name,
                        "status": "cancelling",
                    }));
                }
                AvailabilityState::Checking | AvailabilityState::Downloading => {
                    let previous = av.state;
                    av.state = AvailabilityState::Cancelling;
                    av.updated_at = now_iso();
                    previous
                }
                _ => {
                    return Err(ApiError::new(
                        409,
                        "not_cancellable",
                        "The download can no longer be cancelled",
                    ));
                }
            }
        };
        let Some(tx) = job.cancel.take() else {
            let mut inner = self.inner.lock().await;
            if let Some(av) = inner.availability.get_mut(model_key) {
                av.state = previous_state;
                av.updated_at = now_iso();
            }
            return Err(ApiError::new(
                409,
                "not_cancellable",
                "The download is already being cancelled",
            ));
        };
        let _ = tx.send(());
        self.logger.event(
            "info",
            "model.download.cancel",
            &format!(
                "Cancelling preparation for {}",
                self.cfg.models[model_key].name
            ),
            Logger::with_fields(vec![("model", json!(self.cfg.models[model_key].name))]),
        );
        Ok(json!({
            "object": "proxy.download.cancel",
            "model": self.cfg.models[model_key].name,
            "status": "cancelling",
        }))
    }

    async fn clear_download_job(&self, model_key: usize) {
        let mut slot = self.download_job.lock().await;
        if slot.as_ref().map(|j| j.model_key) == Some(model_key) {
            *slot = None;
        }
    }

    async fn set_availability(
        &self,
        model_key: usize,
        state: AvailabilityState,
        error: Option<String>,
    ) {
        let mut inner = self.inner.lock().await;
        if let Some(av) = inner.availability.get_mut(model_key) {
            av.state = state;
            av.error = error;
            av.updated_at = now_iso();
            if matches!(
                state,
                AvailabilityState::Unknown
                    | AvailabilityState::Available
                    | AvailabilityState::Missing
            ) {
                av.progress = None;
            }
        }
    }

    async fn mark_available_after_check(&self, model_key: usize) -> bool {
        let mut inner = self.inner.lock().await;
        let Some(av) = inner.availability.get_mut(model_key) else {
            return false;
        };
        if av.state != AvailabilityState::Checking {
            return false;
        }
        av.state = AvailabilityState::Available;
        av.error = None;
        av.progress = None;
        av.updated_at = now_iso();
        true
    }

    async fn begin_finalizing(&self, model_key: usize) -> bool {
        let mut inner = self.inner.lock().await;
        let Some(av) = inner.availability.get_mut(model_key) else {
            return false;
        };
        if av.state != AvailabilityState::Downloading && av.state != AvailabilityState::Checking {
            return false;
        }
        av.state = AvailabilityState::Finalizing;
        av.error = None;
        av.updated_at = now_iso();
        true
    }

    async fn observe_download_line(&self, model_key: usize, line: &str) {
        let line = strip_splash_timestamp(line.trim());
        let parsed = parse_download_line(line);
        let lower = line.to_lowercase();
        let starts_loading = lower.starts_with("loading")
            || lower.starts_with("warming up")
            || lower.starts_with("ready");
        if parsed.is_none() && !starts_loading {
            return;
        }
        let mut inner = self.inner.lock().await;
        let (parsed_percent, updated_at) = {
            let Some(av) = inner.availability.get_mut(model_key) else {
                return;
            };
            if av.state != AvailabilityState::Checking
                && av.state != AvailabilityState::Downloading
                && av.state != AvailabilityState::Finalizing
            {
                return;
            }
            if starts_loading {
                av.loading_started = true;
                av.updated_at = now_iso();
            }
            let Some(parsed) = parsed.as_ref() else {
                return;
            };
            let now = Instant::now();
            let prev = av.progress.get_or_insert_with(DownloadProgress::initial);
            let elapsed = now.duration_since(prev.updated_instant).as_secs_f64();
            let delta = parsed.done_bytes - prev.done_bytes;
            if delta > 0.0 && elapsed >= 0.05 {
                let rate = delta / elapsed;
                prev.bytes_per_second = Some(rate);
                prev.eta_seconds = (parsed.total_bytes > parsed.done_bytes && rate > 0.0)
                    .then(|| (parsed.total_bytes - parsed.done_bytes) / rate);
            }
            prev.done_bytes = parsed.done_bytes;
            prev.total_bytes = Some(parsed.total_bytes);
            prev.percent = Some(parsed.percent.unwrap_or_else(|| {
                if parsed.total_bytes > 0.0 {
                    (parsed.done_bytes / parsed.total_bytes * 100.0).clamp(0.0, 100.0)
                } else {
                    0.0
                }
            }));
            prev.updated_at = now_iso();
            prev.updated_instant = now;
            av.updated_at = now_iso();
            (prev.percent, prev.updated_at.clone())
        };
        let Some(parsed) = parsed else {
            return;
        };
        // Keep the legacy top-level download list in sync as well.
        inner.downloads.insert(
            parsed.repo.clone(),
            json!({
                "repo": parsed.repo,
                "state": if parsed_percent.unwrap_or(0.0) >= 100.0 { "done" } else { "downloading" },
                "doneBytes": parsed.done_bytes.round(),
                "totalBytes": parsed.total_bytes.round(),
                "percent": parsed_percent,
                "updatedAt": updated_at,
            }),
        );
    }

    async fn stop_serving_for_download(&self) {
        if self.active_count.load(Ordering::Acquire) > 0 {
            let drain = Duration::from_millis(self.cfg.splash.drain_wait_ms);
            if !drain.is_zero() {
                let deadline = Instant::now() + drain;
                loop {
                    if self.active_count.load(Ordering::Acquire) == 0 {
                        break;
                    }
                    let now = Instant::now();
                    if now >= deadline {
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
        if self.child.lock().await.is_some() {
            self.stop_current().await;
        }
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
            let missing_locally = inner
                .availability
                .get(m.key)
                .map(|a| a.state == AvailabilityState::Missing)
                .unwrap_or(false);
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
            } else if !missing_locally && last.map(|h| h.outcome == "failed").unwrap_or(false) {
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
        let availability_json: Vec<Value>;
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
            availability_json = inner
                .availability
                .iter()
                .map(ModelAvailability::as_json)
                .collect();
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
        let cfg = &self.cfg;
        let status_models: Vec<Value> = models
            .iter()
            .map(|m| {
                let name = m.get("name").cloned().unwrap_or_else(|| m.get("id").cloned().unwrap_or(Value::Null));
                let availability = name
                    .as_str()
                    .and_then(|n| cfg.resolve(n))
                    .and_then(|k| availability_json.get(k))
                    .cloned()
                    .unwrap_or_else(|| json!({"state": "unknown", "localAvailable": false}));
                json!({
                    "name": name,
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
                    "availability": availability,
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

struct ParsedDownload {
    repo: String,
    done_bytes: f64,
    total_bytes: f64,
    percent: Option<f64>,
}

/// Splash prefixes its status lines (`Loading · …`, `Warming up · …`,
/// `Ready · …`) with a local `HH:MM:SS ` timestamp.
fn strip_splash_timestamp(line: &str) -> &str {
    let bytes = line.as_bytes();
    if bytes.len() >= 9
        && bytes[0..2].iter().all(|b| b.is_ascii_digit())
        && bytes[2] == b':'
        && bytes[3..5].iter().all(|b| b.is_ascii_digit())
        && bytes[5] == b':'
        && bytes[6..8].iter().all(|b| b.is_ascii_digit())
        && bytes[8] == b' '
    {
        &line[9..]
    } else {
        line
    }
}

fn parse_download_line(line: &str) -> Option<ParsedDownload> {
    // "Downloading repo: 0.50 of 2.00 GB (25%)"
    let rest = line.strip_prefix("Downloading ")?;
    let (repo, tail) = rest.split_once(": ")?;
    let nums: Vec<&str> = tail
        .split_whitespace()
        .filter(|s| s.chars().all(|c| c.is_ascii_digit() || c == '.'))
        .collect();
    if nums.len() < 2 {
        return None;
    }
    let done = nums[0].parse::<f64>().ok()?;
    let total = nums[1].parse::<f64>().ok()?;
    let percent = tail
        .rfind('(')
        .and_then(|i| tail[i + 1..].split('%').next())
        .and_then(|s| s.parse::<f64>().ok());
    Some(ParsedDownload {
        repo: repo.to_string(),
        done_bytes: (done * 1e9).round(),
        total_bytes: (total * 1e9).round(),
        percent,
    })
}

fn line_indicates_missing_model(line: &str) -> bool {
    let lower = line.to_lowercase();
    lower.contains("hf_hub_offline")
        || lower.contains("not installed")
        || lower.contains("not available locally")
        || lower.contains("model is missing")
        || lower.contains("no local model")
}

fn observe_splash_line(inner: &mut Inner, line: &str) {
    let line = strip_splash_timestamp(line.trim_start());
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
    if let Some(parsed) = parse_download_line(line) {
        let percent = parsed.percent.unwrap_or_else(|| {
            if parsed.total_bytes > 0.0 {
                (parsed.done_bytes / parsed.total_bytes * 100.0).clamp(0.0, 100.0)
            } else {
                0.0
            }
        });
        inner.downloads.insert(
            parsed.repo.clone(),
            json!({
                "repo": parsed.repo,
                "state": if percent >= 100.0 { "done" } else { "downloading" },
                "doneBytes": parsed.done_bytes.round(),
                "totalBytes": parsed.total_bytes.round(),
                "percent": percent,
                "updatedAt": now_iso(),
            }),
        );
    }
    if line.starts_with("Ready") {
        inner.loading_progress = None;
    }
}

fn free_local_port() -> Option<u16> {
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).ok()?;
    listener.local_addr().ok().map(|a| a.port())
}

async fn terminate_process_group(child: &mut Child) {
    let pid = child.id();
    if let Some(pid) = pid {
        unsafe {
            // A preparation process paused at the start of model loading must
            // be resumed before SIGTERM can be handled.
            libc::kill(-(pid as i32), libc::SIGCONT);
            libc::kill(-(pid as i32), libc::SIGTERM);
        }
    }
    let timeout = Duration::from_secs(5);
    if tokio::time::timeout(timeout, child.wait()).await.is_ok() {
        return;
    }
    if let Some(pid) = pid {
        unsafe {
            libc::kill(-(pid as i32), libc::SIGKILL);
        }
    }
    let _ = child.kill().await;
    let _ = child.wait().await;
}

fn spawn_prep_process(
    mgr: &Arc<Manager>,
    model_key: usize,
    port: u16,
    offline: bool,
) -> std::io::Result<Child> {
    let model = &mgr.cfg.models[model_key];
    let mut args: Vec<String> = vec!["serve".into()];
    if offline {
        args.push("--offline".into());
    }
    args.extend([
        "--model".into(),
        model.id.clone(),
        "--port".into(),
        port.to_string(),
        "--host".into(),
        "127.0.0.1".into(),
        "--no-webui".into(),
    ]);
    args.extend(mgr.cfg.splash.default_args.iter().cloned());
    args.extend(model.args.iter().cloned());

    let mut cmd = Command::new(&mgr.cfg.splash.command);
    cmd.args(&args);
    cmd.kill_on_drop(true);
    cmd.stdin(Stdio::null());
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::piped());
    cmd.envs(&mgr.cfg.splash.env);
    cmd.envs(&model.env);
    if let Some(key) = &mgr.cfg.splash.api_key {
        cmd.env("SPLASH_API_KEY", key);
    }
    #[cfg(unix)]
    unsafe {
        cmd.pre_exec(|| {
            libc::setpgid(0, 0);
            Ok(())
        });
    }
    cmd.spawn()
}

fn attach_prep_readers(
    mgr: &Arc<Manager>,
    child: &mut Child,
    model_key: usize,
    recent: &Arc<Mutex<VecDeque<String>>>,
) {
    if let Some(stdout) = child.stdout.take() {
        let mgr2 = mgr.clone();
        let recent2 = recent.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let cleaned = crate::logger::strip_ansi(&line);
                if cleaned.trim().is_empty() {
                    continue;
                }
                {
                    let mut r = recent2.lock().await;
                    if r.len() >= 20 {
                        r.pop_front();
                    }
                    r.push_back(cleaned.clone());
                }
                mgr2.observe_download_line(model_key, &cleaned).await;
                mgr2.logger
                    .event("info", "model.download.output", &cleaned, Map::new());
            }
        });
    }
    if let Some(stderr) = child.stderr.take() {
        let mgr2 = mgr.clone();
        let recent2 = recent.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let cleaned = crate::logger::strip_ansi(&line);
                if cleaned.trim().is_empty() {
                    continue;
                }
                {
                    let mut r = recent2.lock().await;
                    if r.len() >= 20 {
                        r.pop_front();
                    }
                    r.push_back(cleaned.clone());
                }
                mgr2.observe_download_line(model_key, &cleaned).await;
                mgr2.logger
                    .event("info", "model.download.stderr", &cleaned, Map::new());
            }
        });
    }
}

async fn run_prep_process(
    mgr: Arc<Manager>,
    model_key: usize,
    mut cancel_rx: oneshot::Receiver<()>,
    mode: PrepMode,
) {
    let check_first = mode != PrepMode::Download;
    let model = &mgr.cfg.models[model_key];
    let Some(prep_port) = free_local_port() else {
        mgr.set_availability(
            model_key,
            AvailabilityState::Failed,
            Some("could not allocate an internal port".into()),
        )
        .await;
        mgr.clear_download_job(model_key).await;
        return;
    };
    if check_first {
        let mut child = match spawn_prep_process(&mgr, model_key, prep_port, true) {
            Ok(child) => child,
            Err(e) => {
                let msg = format!("Local availability check could not be started: {e}");
                mgr.set_availability(model_key, AvailabilityState::Failed, Some(msg))
                    .await;
                mgr.clear_download_job(model_key).await;
                return;
            }
        };
        mgr.logger.event(
            "info",
            "model.local.check",
            &format!("Checking whether {} is available locally", model.name),
            Logger::with_fields(vec![("model", json!(model.name))]),
        );
        let recent: Arc<Mutex<VecDeque<String>>> = Arc::new(Mutex::new(VecDeque::new()));
        attach_prep_readers(&mgr, &mut child, model_key, &recent);
        let mut found = false;
        let mut cancelled = false;
        loop {
            let loading = {
                let inner = mgr.inner.lock().await;
                inner
                    .availability
                    .get(model_key)
                    .map(|a| a.loading_started)
                    .unwrap_or(false)
            };
            if loading {
                found = true;
                break;
            }
            match child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) => {}
                Err(_) => break,
            }
            let check_ready_url = format!("http://127.0.0.1:{prep_port}/ready");
            if let Ok(r) = mgr
                .client
                .get(&check_ready_url)
                .timeout(Duration::from_millis(100))
                .send()
                .await
                && r.status().is_success()
            {
                found = true;
                break;
            }
            tokio::select! {
                _ = &mut cancel_rx => {
                    cancelled = true;
                    break;
                }
                _ = tokio::time::sleep(Duration::from_millis(50)) => {}
            }
        }
        terminate_process_group(&mut child).await;
        if found
            && (cancel_rx.try_recv().is_ok() || !mgr.mark_available_after_check(model_key).await)
        {
            found = false;
            cancelled = true;
        }
        if found {
            mgr.logger.event(
                "info",
                "model.local.available",
                &format!(
                    "Model {} is available locally; no download is needed",
                    model.name
                ),
                Logger::with_fields(vec![("model", json!(model.name))]),
            );
            mgr.clear_download_job(model_key).await;
            return;
        }
        if cancelled {
            if !mgr.is_shutting_down().await {
                mgr.set_availability(model_key, AvailabilityState::Unknown, None)
                    .await;
            }
            mgr.clear_download_job(model_key).await;
            return;
        }
        let missing = {
            let r = recent.lock().await;
            r.iter().any(|l| line_indicates_missing_model(l))
        };
        if !missing {
            let detail = {
                let r = recent.lock().await;
                if r.is_empty() {
                    "local availability check failed".to_string()
                } else {
                    r.iter().cloned().collect::<Vec<_>>().join(" | ")
                }
            };
            mgr.logger.error(
                "model.local.check_failed",
                &format!("Local check for {} failed: {detail}", model.name),
                Logger::with_fields(vec![("model", json!(model.name))]),
            );
            // A failed check is not proof that the model is missing or
            // unusable; leave requests able to try the model and report the
            // real start error.
            mgr.set_availability(model_key, AvailabilityState::Unknown, Some(detail))
                .await;
            mgr.clear_download_job(model_key).await;
            return;
        }
        mgr.logger.event(
            "info",
            "model.local.missing",
            &format!(
                "Model {} is not available locally (not downloaded){}",
                model.name,
                if mode == PrepMode::CheckOnly {
                    ""
                } else {
                    "; starting download"
                }
            ),
            Logger::with_fields(vec![("model", json!(model.name))]),
        );
        if mode == PrepMode::CheckOnly {
            mgr.set_availability(model_key, AvailabilityState::Missing, None)
                .await;
            mgr.clear_download_job(model_key).await;
            return;
        }
        let transitioned_to_download = {
            let mut inner = mgr.inner.lock().await;
            if let Some(av) = inner.availability.get_mut(model_key)
                && av.state == AvailabilityState::Checking
            {
                av.state = AvailabilityState::Downloading;
                av.progress = Some(DownloadProgress::initial());
                av.loading_started = false;
                av.updated_at = now_iso();
                true
            } else {
                false
            }
        };
        if !transitioned_to_download {
            if !mgr.is_shutting_down().await {
                mgr.set_availability(model_key, AvailabilityState::Unknown, None)
                    .await;
            }
            mgr.clear_download_job(model_key).await;
            return;
        }
    }

    let mut child = match spawn_prep_process(&mgr, model_key, prep_port, false) {
        Ok(child) => child,
        Err(e) => {
            let msg = format!("Download process could not be started: {e}");
            mgr.logger.error("model.download.failed", &msg, Map::new());
            mgr.set_availability(model_key, AvailabilityState::Failed, Some(msg))
                .await;
            mgr.clear_download_job(model_key).await;
            return;
        }
    };
    let prep_pid = child.id();
    mgr.logger.event(
        "info",
        "model.download.process",
        &format!("Preparing {} in background", model.name),
        Logger::with_fields(vec![
            ("model", json!(model.name)),
            ("upstreamModel", json!(model.id)),
            ("pid", json!(prep_pid)),
            ("port", json!(prep_port)),
        ]),
    );

    let recent: Arc<Mutex<VecDeque<String>>> = Arc::new(Mutex::new(VecDeque::new()));
    attach_prep_readers(&mgr, &mut child, model_key, &recent);

    let ready_url = format!("http://127.0.0.1:{prep_port}/ready");
    let mut guard: Option<tokio::sync::OwnedMutexGuard<()>> = None;
    let mut success = false;
    let mut cancelled = false;
    let mut exit_message: Option<String> = None;

    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if !success && !cancelled {
                    exit_message = Some(format!("preparation process exited ({status})"));
                }
                break;
            }
            Ok(None) => {}
            Err(e) => {
                exit_message = Some(format!("could not read preparation process status: {e}"));
                break;
            }
        }

        if guard.is_none() {
            let loading_started = {
                let inner = mgr.inner.lock().await;
                inner
                    .availability
                    .get(model_key)
                    .map(|a| a.loading_started)
                    .unwrap_or(false)
            };
            if loading_started {
                // Splash prints "Loading" before it starts loading weights.
                // Pause it until the previously serving instance has been
                // drained and stopped so two models never load concurrently.
                if let Some(pid) = prep_pid {
                    unsafe {
                        libc::kill(-(pid as i32), libc::SIGSTOP);
                    }
                }
                let op_guard = mgr.operation_lock.clone().lock_owned().await;
                if cancel_rx.try_recv().is_ok() || !mgr.begin_finalizing(model_key).await {
                    cancelled = true;
                    break;
                }
                mgr.stop_serving_for_download().await;
                guard = Some(op_guard);
                if let Some(pid) = prep_pid {
                    unsafe {
                        libc::kill(-(pid as i32), libc::SIGCONT);
                    }
                }
            } else {
                tokio::select! {
                    _ = &mut cancel_rx => {
                        cancelled = true;
                        break;
                    }
                    _ = tokio::time::sleep(Duration::from_millis(75)) => {}
                }
                continue;
            }
        }

        if let Ok(r) = mgr
            .client
            .get(&ready_url)
            .timeout(Duration::from_millis(400))
            .send()
            .await
            && r.status().is_success()
        {
            if guard.is_none() {
                let op_guard = mgr.operation_lock.clone().lock_owned().await;
                if cancel_rx.try_recv().is_ok() || !mgr.begin_finalizing(model_key).await {
                    cancelled = true;
                    break;
                }
                mgr.stop_serving_for_download().await;
                guard = Some(op_guard);
            }
            success = true;
            break;
        }

        tokio::select! {
            _ = &mut cancel_rx => {
                cancelled = true;
                break;
            }
            _ = tokio::time::sleep(Duration::from_millis(150)) => {}
        }
    }

    if success || cancelled || exit_message.is_some() {
        terminate_process_group(&mut child).await;
    }
    drop(guard);

    if success {
        {
            let mut inner = mgr.inner.lock().await;
            if let Some(av) = inner.availability.get_mut(model_key) {
                av.state = AvailabilityState::Available;
                av.error = None;
                av.progress = None;
                av.updated_at = now_iso();
            }
        }
        mgr.logger.event(
            "info",
            "model.download.done",
            &format!("{} is now available locally", model.name),
            Logger::with_fields(vec![("model", json!(model.name))]),
        );
    } else if cancelled {
        if !mgr.is_shutting_down().await {
            mgr.set_availability(model_key, AvailabilityState::Missing, None)
                .await;
        }
    } else {
        let detail = {
            let r = recent.lock().await;
            let lines: Vec<&str> = r.iter().map(|s| s.as_str()).collect();
            if lines.is_empty() {
                exit_message.unwrap_or_else(|| "unknown preparation error".into())
            } else {
                lines.join(" | ")
            }
        };
        mgr.logger.error(
            "model.download.failed",
            &format!("Preparation of {} failed: {detail}", model.name),
            Logger::with_fields(vec![("model", json!(model.name))]),
        );
        mgr.set_availability(model_key, AvailabilityState::Failed, Some(detail))
            .await;
    }
    mgr.clear_download_job(model_key).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_splash_status_timestamps() {
        assert_eq!(
            strip_splash_timestamp("12:34:56 Loading · owner/model"),
            "Loading · owner/model"
        );
        assert_eq!(
            strip_splash_timestamp("Loading · owner/model"),
            "Loading · owner/model"
        );
        assert_eq!(strip_splash_timestamp("äöü Loading"), "äöü Loading");
        assert_eq!(strip_splash_timestamp("1:34:56 Loading"), "1:34:56 Loading");
    }

    #[test]
    fn parses_download_progress_lines() {
        let parsed = parse_download_line("Downloading owner/model: 0.50 of 2.00 GB (25%)").unwrap();
        assert_eq!(parsed.repo, "owner/model");
        assert_eq!(parsed.done_bytes, 500_000_000.0);
        assert_eq!(parsed.total_bytes, 2_000_000_000.0);
        assert_eq!(parsed.percent, Some(25.0));
        assert!(parse_download_line("12:34:56 Downloading owner/model: 0.50 of 2.00 GB").is_none());
    }
}
