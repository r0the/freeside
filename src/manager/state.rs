use crate::stats::{Counter, StatRecord, StatsStore, now_iso};
use serde_json::{Value, json};
use std::collections::{BTreeMap, VecDeque};
use std::time::Instant;
use tokio::sync::oneshot;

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
}

#[derive(Debug, Clone)]
pub(super) struct ModelAvailability {
    pub(super) state: AvailabilityState,
    pub(super) error: Option<String>,
    pub(super) progress: Option<DownloadProgress>,
    pub(super) loading_started: bool,
    pub(super) updated_at: String,
}

impl ModelAvailability {
    pub(super) fn unknown() -> Self {
        Self {
            state: AvailabilityState::Unknown,
            error: None,
            progress: None,
            loading_started: false,
            updated_at: now_iso(),
        }
    }

    pub(super) fn as_json(&self) -> Value {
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

pub(super) struct ActiveDownload {
    pub(super) model_key: usize,
    pub(super) cancel: Option<oneshot::Sender<()>>,
    pub(super) handle: Option<tokio::task::JoinHandle<()>>,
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

pub(super) struct Inner {
    pub(super) phase: Phase,
    pub(super) current_model: Option<usize>,
    pub(super) last_model: Option<usize>,
    pub(super) pid: Option<u32>,
    pub(super) error: Option<String>,
    pub(super) started_at: Option<String>,
    pub(super) started_instant: Option<Instant>,
    pub(super) ready_at: Option<String>,
    pub(super) last_switch_ms: Option<u64>,
    pub(super) pending_switch: Option<String>,
    pub(super) shutting_down: bool,
    pub(super) instance_seq: u64,
    pub(super) next_request_id: u64,
    pub(super) next_queue_id: u64,
    pub(super) request_counts: Counter,
    pub(super) by_model_counts: BTreeMap<String, Counter>,
    pub(super) model_history: VecDeque<ModelHistoryEntry>,
    pub(super) last_generation: Option<Value>,
    pub(super) session_records: Vec<StatRecord>,
    pub(super) active: BTreeMap<u64, ActiveRequest>,
    pub(super) splash_log: SplashLog,
    pub(super) memory_samples: VecDeque<Value>,
    pub(super) downloads: BTreeMap<String, Value>,
    pub(super) loading_progress: Option<Value>,
    pub(super) availability: Vec<ModelAvailability>,
    pub(super) stats_store: StatsStore,
}
