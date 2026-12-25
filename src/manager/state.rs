use crate::splash_output::line_indicates_missing_model;
use crate::stats::{Counter, now_iso};
use serde_json::{Value, json};
use std::collections::{BTreeMap, VecDeque};
use std::time::Instant;
use tokio::sync::oneshot;

/// Lokale Verfügbarkeit eines Modells (Fakt über den lokalen Cache),
/// unabhängig davon, ob gerade ein Preparation-Job läuft.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Local {
    Unknown { last_error: Option<String> },
    Available,
    Missing,
    Failed { error: String },
}

impl Local {
    pub(super) fn as_str(&self) -> &'static str {
        match self {
            Local::Unknown { .. } => "unknown",
            Local::Available => "available",
            Local::Missing => "missing",
            Local::Failed { .. } => "failed",
        }
    }

    pub(super) fn error(&self) -> Option<&str> {
        match self {
            Local::Unknown { last_error } => last_error.as_deref(),
            Local::Failed { error } => Some(error),
            Local::Available | Local::Missing => None,
        }
    }
}

#[derive(Debug, Clone)]
pub(super) enum ServeFailure {
    Start { message: String },
    Crash { message: String },
}

impl ServeFailure {
    pub(super) fn message(&self) -> &str {
        match self {
            ServeFailure::Start { message } | ServeFailure::Crash { message } => message,
        }
    }
}

/// Lebenszyklus der einen Serving-Instanz.
#[derive(Debug)]
pub(super) enum Serving {
    Idle,
    Starting {
        model: usize,
        instance: u64,
        pid: Option<u32>,
        started_at: String,
    },
    Ready {
        model: usize,
        instance: u64,
        pid: u32,
        started_at: String,
        ready_at: String,
    },
    Stopping {
        model: usize,
        instance: u64,
        pid: Option<u32>,
        started_at: String,
        ready_at: Option<String>,
    },
    Failed {
        failure: ServeFailure,
        started_at: String,
    },
}

impl Serving {
    pub(super) fn phase(&self) -> Phase {
        match self {
            Serving::Idle => Phase::Stopped,
            Serving::Starting { .. } => Phase::Starting,
            Serving::Ready { .. } => Phase::Ready,
            Serving::Stopping { .. } => Phase::Stopping,
            Serving::Failed { .. } => Phase::Failed,
        }
    }

    pub(super) fn current_model(&self) -> Option<usize> {
        match self {
            Serving::Starting { model, .. }
            | Serving::Ready { model, .. }
            | Serving::Stopping { model, .. } => Some(*model),
            Serving::Idle | Serving::Failed { .. } => None,
        }
    }

    pub(super) fn ready_model(&self) -> Option<usize> {
        match self {
            Serving::Ready { model, .. } => Some(*model),
            _ => None,
        }
    }

    pub(super) fn is_ready(&self) -> bool {
        matches!(self, Serving::Ready { .. })
    }

    pub(super) fn is_idle(&self) -> bool {
        matches!(self, Serving::Idle)
    }

    pub(super) fn instance(&self) -> Option<u64> {
        match self {
            Serving::Starting { instance, .. }
            | Serving::Ready { instance, .. }
            | Serving::Stopping { instance, .. } => Some(*instance),
            Serving::Idle | Serving::Failed { .. } => None,
        }
    }

    pub(super) fn pid(&self) -> Option<u32> {
        match self {
            Serving::Starting { pid, .. } | Serving::Stopping { pid, .. } => *pid,
            Serving::Ready { pid, .. } => Some(*pid),
            Serving::Idle | Serving::Failed { .. } => None,
        }
    }

    pub(super) fn started_at(&self) -> Option<&str> {
        match self {
            Serving::Starting { started_at, .. }
            | Serving::Ready { started_at, .. }
            | Serving::Stopping { started_at, .. }
            | Serving::Failed { started_at, .. } => Some(started_at),
            Serving::Idle => None,
        }
    }

    pub(super) fn ready_at(&self) -> Option<&str> {
        match self {
            Serving::Ready { ready_at, .. } => Some(ready_at),
            Serving::Stopping { ready_at, .. } => ready_at.as_deref(),
            Serving::Idle | Serving::Starting { .. } | Serving::Failed { .. } => None,
        }
    }

    pub(super) fn error(&self) -> Option<&str> {
        match self {
            Serving::Failed { failure, .. } => Some(failure.message()),
            _ => None,
        }
    }
}

/// Projektion der Serving-Phase für API/Status (kein gespeicherter Zustand).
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Lifecycle {
    Running,
    ShuttingDown,
}

impl Lifecycle {
    pub(super) fn is_shutting_down(self) -> bool {
        matches!(self, Lifecycle::ShuttingDown)
    }
}

#[derive(Debug, Clone)]
pub(super) struct DownloadProgress {
    pub(super) done_bytes: f64,
    pub(super) total_bytes: Option<f64>,
    pub(super) percent: Option<f64>,
    pub(super) bytes_per_second: Option<f64>,
    pub(super) eta_seconds: Option<f64>,
    pub(super) updated_at: String,
    pub(super) updated_instant: Instant,
}

impl DownloadProgress {
    pub(super) fn initial() -> Self {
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

    fn as_json(&self) -> Value {
        let percent = self.percent.or_else(|| {
            self.total_bytes
                .filter(|t| *t > 0.0)
                .map(|t| (self.done_bytes / t * 100.0).clamp(0.0, 100.0))
        });
        json!({
            "doneBytes": self.done_bytes.round(),
            "totalBytes": self.total_bytes.map(|v| v.round()),
            "percent": percent,
            "bytesPerSecond": self.bytes_per_second,
            "etaSeconds": self.eta_seconds,
            "updatedAt": self.updated_at,
        })
    }
}

/// Faktische lokale Verfügbarkeit eines Modells.
#[derive(Debug, Clone)]
pub(super) struct ModelSlot {
    pub(super) local: Local,
    pub(super) updated_at: String,
}

impl ModelSlot {
    pub(super) fn unknown() -> Self {
        Self {
            local: Local::Unknown { last_error: None },
            updated_at: now_iso(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PrepMode {
    /// Check local cache only; never download.
    CheckOnly,
    /// Check local cache first; download only if the model is missing.
    CheckThenDownload,
    /// The model is already known to be missing; download directly.
    Download,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PrepStage {
    Checking,
    Downloading,
    Finalizing,
    Cancelling,
}

impl PrepStage {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            PrepStage::Checking => "checking",
            PrepStage::Downloading => "downloading",
            PrepStage::Finalizing => "finalizing",
            PrepStage::Cancelling => "cancelling",
        }
    }
}

/// Der höchstens eine globale Preparation-Job (Check/Download/Finalisierung).
#[derive(Debug)]
pub(super) struct PrepJob {
    pub(super) model: usize,
    pub(super) stage: PrepStage,
    pub(super) progress: Option<DownloadProgress>,
    pub(super) loading_started: bool,
    pub(super) cancel: Option<oneshot::Sender<()>>,
}

#[derive(Debug, Clone)]
pub struct SplashLogLine {
    pub seq: u64,
    pub ts: String,
    pub line: String,
}

#[derive(Debug)]
pub(super) struct SplashLog {
    pub(super) instance_id: u64,
    pub(super) model: Option<String>,
    pub(super) model_id: Option<String>,
    pub(super) seq: u64,
    pub(super) lines: VecDeque<SplashLogLine>,
    pub(super) truncated: bool,
    pub(super) dropped_lines: u64,
}

impl SplashLog {
    pub(super) fn new() -> Self {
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
pub(super) struct ActiveRequest {
    pub(super) id: u64,
    pub(super) method: String,
    pub(super) path: String,
    pub(super) model: String,
    pub(super) upstream_model: String,
    pub(super) client: Option<String>,
    pub(super) streaming: bool,
    pub(super) queue_wait_ms: Option<f64>,
    pub(super) generation: bool,
    pub(super) started_at: String,
    pub(super) started_ms: Instant,
    /// Heuristische Kontextgröße (Body-Scan, Zeichen/4) — nur für die
    /// Prefill-Schätzung aktiver Streaming-Requests; `tokens_in` ersetzt sie,
    /// sobald die `usage` des Upstreams eingetroffen ist.
    pub(super) estimated_prompt_tokens: Option<u64>,
    pub(super) tokens_in: Option<f64>,
    pub(super) tokens_out: Option<f64>,
    pub(super) cached_tokens: Option<f64>,
    pub(super) ttft_ms: Option<f64>,
    pub(super) prefill_ms: Option<f64>,
    pub(super) decode_ms: Option<f64>,
    pub(super) decode_tok_per_sec: Option<f64>,
    pub(super) splash_request: Option<u64>,
    pub(super) effort: Option<String>,
}

#[derive(Debug, Clone)]
pub(super) struct ModelHistoryEntry {
    pub(super) model_key: usize,
    pub(super) started_at: Option<String>,
    pub(super) ready_at: Option<String>,
    pub(super) duration_ms: u64,
    pub(super) outcome: String,
    pub(super) error: Option<String>,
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

/// Einzige Wahrheit über Serving-, lokale Verfügbarkeits-, Preparation- und
/// Lebenszyklus-Zustände. Übergänge laufen ausschließlich über die Methoden
/// dieses Typs; Status-/API-Ansichten werden daraus abgeleitet.
///
/// Abgrenzung Statistik (PLAN §10.1): Request-Statistiken liegen nicht mehr
/// hier (keine `session_records`, kein `StatsStore`); sie werden inkrementell
/// von der dedizierten `StatsEngine` (`src/stats.rs`) geführt. Hier bleiben
/// nur Live-Zähler (`request_counts`, `by_model_counts`), der begrenzte
/// `model_history`-Ringpuffer und `last_generation`.
pub(super) struct RouterState {
    pub(super) serving: Serving,
    pub(super) lifecycle: Lifecycle,
    pub(super) models: Vec<ModelSlot>,
    pub(super) prep: Option<PrepJob>,
    pub(super) last_model: Option<usize>,
    pub(super) last_switch_ms: Option<u64>,
    pub(super) pending_switch: Option<usize>,
    pub(super) instance_seq: u64,
    pub(super) next_request_id: u64,
    pub(super) next_queue_id: u64,
    pub(super) request_counts: Counter,
    pub(super) by_model_counts: BTreeMap<String, Counter>,
    pub(super) model_history: VecDeque<ModelHistoryEntry>,
    pub(super) last_generation: Option<Value>,
    pub(super) active: BTreeMap<u64, ActiveRequest>,
    pub(super) splash_log: SplashLog,
    pub(super) memory_samples: VecDeque<Value>,
    pub(super) downloads: BTreeMap<String, Value>,
    pub(super) loading_progress: Option<Value>,
}

impl RouterState {
    pub(super) fn new(model_count: usize) -> Self {
        Self {
            serving: Serving::Idle,
            lifecycle: Lifecycle::Running,
            models: (0..model_count).map(|_| ModelSlot::unknown()).collect(),
            prep: None,
            last_model: None,
            last_switch_ms: None,
            pending_switch: None,
            instance_seq: 0,
            next_request_id: 1,
            next_queue_id: 1,
            request_counts: Counter::default(),
            by_model_counts: BTreeMap::new(),
            model_history: VecDeque::new(),
            last_generation: None,
            active: BTreeMap::new(),
            splash_log: SplashLog::new(),
            memory_samples: VecDeque::new(),
            downloads: BTreeMap::new(),
            loading_progress: None,
        }
    }

    // ----- Serving-Übergänge -----

    /// `Idle`/`Failed` → `Starting`; erhöht die Instanz-ID und ersetzt den Logpuffer.
    pub(super) fn begin_serving(
        &mut self,
        model_key: usize,
        model_name: &str,
        model_id: &str,
    ) -> (u64, Instant, String) {
        self.instance_seq += 1;
        let instance = self.instance_seq;
        let started_at = now_iso();
        let started_instant = Instant::now();
        self.serving = Serving::Starting {
            model: model_key,
            instance,
            pid: None,
            started_at: started_at.clone(),
        };
        self.downloads.clear();
        self.loading_progress = None;
        let mut log = SplashLog::new();
        log.instance_id = instance;
        log.model = Some(model_name.to_string());
        log.model_id = Some(model_id.to_string());
        self.splash_log = log;
        (instance, started_instant, started_at)
    }

    pub(super) fn set_starting_pid(&mut self, pid: Option<u32>) {
        if let Serving::Starting { pid: current, .. } = &mut self.serving {
            *current = pid;
        }
    }

    /// `Starting` → `Ready` (benötigt eine PID), setzt das Modell lokal auf `Available`.
    pub(super) fn mark_serving_ready(&mut self, model_key: usize) -> Option<String> {
        match std::mem::replace(&mut self.serving, Serving::Idle) {
            Serving::Starting {
                model,
                instance,
                pid: Some(pid),
                started_at,
            } if model == model_key => {
                let ready_at = now_iso();
                self.serving = Serving::Ready {
                    model,
                    instance,
                    pid,
                    started_at,
                    ready_at: ready_at.clone(),
                };
                self.set_local(model_key, Local::Available);
                self.loading_progress = None;
                Some(ready_at)
            }
            other => {
                self.serving = other;
                None
            }
        }
    }

    pub(super) fn begin_stopping(&mut self) {
        self.serving = match std::mem::replace(&mut self.serving, Serving::Idle) {
            Serving::Starting {
                model,
                instance,
                pid,
                started_at,
            } => Serving::Stopping {
                model,
                instance,
                pid,
                started_at,
                ready_at: None,
            },
            Serving::Ready {
                model,
                instance,
                pid,
                started_at,
                ready_at,
            } => Serving::Stopping {
                model,
                instance,
                pid: Some(pid),
                started_at,
                ready_at: Some(ready_at),
            },
            Serving::Stopping {
                model,
                instance,
                pid,
                started_at,
                ready_at,
            } => Serving::Stopping {
                model,
                instance,
                pid,
                started_at,
                ready_at,
            },
            _ => Serving::Idle,
        };
    }

    pub(super) fn mark_stopped(&mut self) {
        self.serving = Serving::Idle;
        self.loading_progress = None;
    }

    /// Fehlgeschlagener Start: bei fehlendem Modell wird `Local::Missing` gesetzt
    /// und die Instanz bleibt `Idle`; sonst `Serving::Failed` + `Local::Unknown`.
    pub(super) fn mark_start_failed(
        &mut self,
        model_key: usize,
        message: &str,
        elapsed_ms: u64,
        started_at: &str,
        structured_missing: bool,
    ) -> bool {
        let missing = structured_missing
            || self
                .splash_log
                .lines
                .iter()
                .rev()
                .take(80)
                .any(|l| line_indicates_missing_model(&l.line));
        if missing {
            self.set_local(model_key, Local::Missing);
            self.serving = Serving::Idle;
        } else {
            self.set_local(
                model_key,
                Local::Unknown {
                    last_error: Some(message.to_string()),
                },
            );
            self.serving = Serving::Failed {
                failure: ServeFailure::Start {
                    message: message.to_string(),
                },
                started_at: started_at.to_string(),
            };
        }
        self.loading_progress = None;
        self.model_history.push_back(ModelHistoryEntry {
            model_key,
            started_at: Some(started_at.to_string()),
            ready_at: None,
            duration_ms: elapsed_ms,
            outcome: if missing { "not_available" } else { "failed" }.into(),
            error: if missing {
                None
            } else {
                Some(message.to_string())
            },
        });
        while self.model_history.len() > 20 {
            self.model_history.pop_front();
        }
        missing
    }

    // ----- Lokale Verfügbarkeit -----

    pub(super) fn set_local(&mut self, model_key: usize, local: Local) {
        if let Some(slot) = self.models.get_mut(model_key) {
            slot.local = local;
            slot.updated_at = now_iso();
        }
    }

    pub(super) fn local(&self, model_key: usize) -> Option<&Local> {
        self.models.get(model_key).map(|s| &s.local)
    }

    /// Effektiver Verfügbarkeits-String (Job-Zustand vor lokalem Zustand),
    /// wie ihn `/status`, `/v1/models` und Fehlermeldungen verwenden.
    pub(super) fn availability_state(&self, model_key: usize) -> &'static str {
        if let Some(job) = self.prep.as_ref().filter(|j| j.model == model_key) {
            job.stage.as_str()
        } else {
            self.models
                .get(model_key)
                .map(|s| s.local.as_str())
                .unwrap_or("unknown")
        }
    }

    pub(super) fn is_checking(&self, model_key: usize) -> bool {
        self.prep
            .as_ref()
            .is_some_and(|j| j.model == model_key && j.stage == PrepStage::Checking)
    }

    pub(super) fn prep_loading_started(&self, model_key: usize) -> bool {
        self.prep
            .as_ref()
            .filter(|j| j.model == model_key)
            .map(|j| j.loading_started)
            .unwrap_or(false)
    }

    pub(super) fn model_availability_json(&self, model_key: usize) -> Value {
        let Some(slot) = self.models.get(model_key) else {
            return Value::Null;
        };
        let job = self.prep.as_ref().filter(|j| j.model == model_key);
        let state = job
            .map(|j| j.stage.as_str())
            .unwrap_or_else(|| slot.local.as_str());
        let error = if job.is_some() {
            None
        } else {
            slot.local.error()
        };
        let progress = job
            .and_then(|j| j.progress.as_ref())
            .map(DownloadProgress::as_json);
        json!({
            "state": state,
            "localAvailable": state == "available",
            "error": error,
            "updatedAt": slot.updated_at,
            "download": progress,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_state(model_count: usize) -> RouterState {
        RouterState::new(model_count)
    }

    fn downloading_job(model_key: usize) -> PrepJob {
        PrepJob {
            model: model_key,
            stage: PrepStage::Downloading,
            progress: Some(DownloadProgress::initial()),
            loading_started: false,
            cancel: None,
        }
    }

    #[test]
    fn serving_projects_phase_and_fields() {
        let mut state = test_state(1);
        let (instance, _, started_at) = state.begin_serving(0, "M", "owner/M");
        assert_eq!(state.serving.phase().as_str(), "starting");
        assert_eq!(state.serving.current_model(), Some(0));
        assert_eq!(state.serving.pid(), None);

        state.set_starting_pid(Some(4711));
        let ready_at = state.mark_serving_ready(0).unwrap();
        assert_eq!(state.serving.phase().as_str(), "ready");
        assert_eq!(state.serving.pid(), Some(4711));
        assert_eq!(state.serving.started_at(), Some(started_at.as_str()));
        assert_eq!(state.serving.ready_at(), Some(ready_at.as_str()));
        assert_eq!(state.local(0), Some(&Local::Available));
        assert_eq!(state.availability_state(0), "available");
        assert_eq!(state.serving.instance(), Some(instance));
    }

    #[test]
    fn failed_start_missing_model_sets_missing_and_idle() {
        let mut state = test_state(1);
        state.begin_serving(0, "M", "owner/M");
        state.splash_log.lines.push_back(SplashLogLine {
            seq: 1,
            ts: now_iso(),
            line: "model is missing locally".into(),
        });
        let missing = state.mark_start_failed(0, "exit", 5, "2026-01-01T00:00:00.000Z", false);
        assert!(missing);
        assert!(state.serving.is_idle());
        assert_eq!(state.local(0), Some(&Local::Missing));
        assert_eq!(state.serving.error(), None);
        assert_eq!(state.model_history.back().unwrap().outcome, "not_available");
    }

    #[test]
    fn failed_start_structured_missing_sets_missing_without_log_line() {
        let mut state = test_state(1);
        state.begin_serving(0, "M", "owner/M");
        let missing = state.mark_start_failed(
            0,
            "install: not installed",
            5,
            "2026-01-01T00:00:00.000Z",
            true,
        );
        assert!(missing);
        assert!(state.serving.is_idle());
        assert_eq!(state.local(0), Some(&Local::Missing));
    }

    #[test]
    fn failed_start_sets_failed_and_keeps_model_retryable() {
        let mut state = test_state(1);
        state.begin_serving(0, "M", "owner/M");
        let missing = state.mark_start_failed(0, "boom", 7, "2026-01-01T00:00:00.000Z", false);
        assert!(!missing);
        assert_eq!(state.serving.phase().as_str(), "failed");
        assert_eq!(state.serving.error(), Some("boom"));
        match state.local(0) {
            Some(Local::Unknown {
                last_error: Some(err),
            }) => assert_eq!(err, "boom"),
            other => panic!("unexpected local state: {other:?}"),
        }
        assert_eq!(state.availability_state(0), "unknown");
    }

    #[test]
    fn prep_job_overrides_derived_availability_state() {
        let mut state = test_state(1);
        state.models[0].local = Local::Failed {
            error: "old failure".into(),
        };
        state.prep = Some(downloading_job(0));
        assert_eq!(state.availability_state(0), "downloading");
        let view = state.model_availability_json(0);
        assert_eq!(view["state"], "downloading");
        assert_eq!(view["localAvailable"], false);
        assert!(view["error"].is_null());
        assert!(view["download"].is_object());

        state.prep.as_mut().unwrap().stage = PrepStage::Finalizing;
        assert_eq!(state.availability_state(0), "finalizing");

        state.prep = None;
        assert_eq!(state.availability_state(0), "failed");
        let view = state.model_availability_json(0);
        assert_eq!(view["error"], "old failure");
        assert!(view["download"].is_null());
    }

    #[test]
    fn stopping_replaces_ready_and_idle_clears_fields() {
        let mut state = test_state(1);
        state.begin_serving(0, "M", "owner/M");
        state.set_starting_pid(Some(7));
        state.mark_serving_ready(0).unwrap();
        state.begin_stopping();
        assert_eq!(state.serving.phase().as_str(), "stopping");
        assert_eq!(state.serving.current_model(), Some(0));
        assert_eq!(state.serving.pid(), Some(7));
        assert!(state.serving.ready_at().is_some());
        state.mark_stopped();
        assert_eq!(state.serving.phase().as_str(), "stopped");
        assert_eq!(state.serving.current_model(), None);
        assert_eq!(state.serving.pid(), None);
        assert_eq!(state.serving.started_at(), None);
        assert_eq!(state.serving.ready_at(), None);
    }
}
