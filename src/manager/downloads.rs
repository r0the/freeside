use super::Manager;
use super::prep::run_prep_process;
use super::state::{DownloadProgress, Local, PrepJob, PrepMode, PrepStage, RouterState};
use crate::error::ApiError;
use crate::logger::Logger;
use crate::shutdown::wait_for_shutdown;
use crate::stats::now_iso;
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use tokio::sync::oneshot;

impl Manager {
    pub async fn model_unavailable_error(&self, model_key: usize) -> Option<ApiError> {
        let inner = self.inner.lock().await;
        let slot = inner.models.get(model_key)?;
        let name = &self.cfg.models[model_key].name;
        let detail = if let Some(job) = inner.prep.as_ref().filter(|j| j.model == model_key) {
            match job.stage {
                PrepStage::Checking => "Its local availability is being checked.".to_string(),
                PrepStage::Downloading => {
                    let pct = job
                        .progress
                        .as_ref()
                        .and_then(|p| p.percent)
                        .map(|p| format!(" ({p:.0}%)"))
                        .unwrap_or_default();
                    format!("It is being downloaded{pct}. Check the Freeside status page.")
                }
                PrepStage::Finalizing => {
                    "The download is complete and the model is being finalized.".to_string()
                }
                PrepStage::Cancelling => "The download is being cancelled.".to_string(),
            }
        } else {
            match &slot.local {
                Local::Unknown { .. } | Local::Available => return None,
                Local::Missing => {
                    "It is not available locally. Start the download on the Freeside status page."
                        .to_string()
                }
                Local::Failed { error } => {
                    format!(
                        "The last local preparation failed: {error}. Retry it on the Freeside status page."
                    )
                }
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
        let mut handle_slot = self.prep_handle.lock().await;
        let (prep_mode, rx, availability) = {
            let mut guard = self.inner.lock().await;
            let inner = &mut *guard;
            if inner.lifecycle.is_shutting_down() {
                return Err(ApiError::new(
                    503,
                    "shutting_down",
                    "freeside is shutting down",
                ));
            }
            if let Some(job) = inner.prep.as_ref() {
                return Err(ApiError::new(
                    409,
                    "download_in_progress",
                    format!(
                        "A download for {} is already in progress",
                        self.cfg.models[job.model].name
                    ),
                ));
            }
            let Some(slot) = inner.models.get(model_key) else {
                return Err(ApiError::new(500, "internal_error", "unknown model"));
            };
            let check_first = matches!(slot.local, Local::Unknown { .. });
            if matches!(slot.local, Local::Available) {
                return Err(ApiError::new(
                    409,
                    "already_available",
                    format!(
                        "{} is already available locally",
                        self.cfg.models[model_key].name
                    ),
                ));
            }
            let prep_mode = if check_first {
                PrepMode::CheckThenDownload
            } else {
                PrepMode::Download
            };
            let (tx, rx) = oneshot::channel();
            let (stage, progress) = if check_first {
                (PrepStage::Checking, None)
            } else {
                (PrepStage::Downloading, Some(DownloadProgress::initial()))
            };
            inner.prep = Some(PrepJob {
                model: model_key,
                stage,
                progress,
                loading_started: false,
                cancel: Some(tx),
            });
            if let Some(slot) = inner.models.get_mut(model_key) {
                slot.updated_at = now_iso();
            }
            // A previous offline start failure is no longer the current
            // proxy error once the user starts the download.
            if matches!(inner.serving, super::state::Serving::Failed { .. }) {
                inner.serving = super::state::Serving::Idle;
            }
            let availability = inner.model_availability_json(model_key);
            (prep_mode, rx, availability)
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
        *handle_slot = Some(handle);
        drop(handle_slot);
        Ok(json!({
            "object": "proxy.download",
            "model": self.cfg.models[model_key].name,
            "availability": availability,
        }))
    }

    async fn start_check_only(self: &Arc<Self>, model_key: usize) -> bool {
        let mut handle_slot = self.prep_handle.lock().await;
        let rx = {
            let mut guard = self.inner.lock().await;
            let inner = &mut *guard;
            if inner.prep.is_some() {
                return false;
            }
            if inner.lifecycle.is_shutting_down() || !inner.serving.is_idle() {
                return false;
            }
            let Some(slot) = inner.models.get_mut(model_key) else {
                return false;
            };
            if !matches!(slot.local, Local::Unknown { .. }) {
                return false;
            }
            slot.local = Local::Unknown { last_error: None };
            slot.updated_at = now_iso();
            let (tx, rx) = oneshot::channel();
            inner.prep = Some(PrepJob {
                model: model_key,
                stage: PrepStage::Checking,
                progress: None,
                loading_started: false,
                cancel: Some(tx),
            });
            rx
        };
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
        *handle_slot = Some(handle);
        true
    }

    pub(super) async fn startup_check_loop(self: Arc<Self>) {
        let mut shutdown_rx = self.subscribe_shutdown();
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_millis(500)) => {}
            _ = wait_for_shutdown(&mut shutdown_rx) => return,
        }
        for model_key in 0..self.cfg.models.len() {
            loop {
                if self.shutdown_phase().is_shutting_down() {
                    return;
                }
                {
                    let inner = self.inner.lock().await;
                    if inner.lifecycle.is_shutting_down() || !inner.serving.is_idle() {
                        return;
                    }
                    if inner.availability_state(model_key) != "unknown" {
                        break;
                    }
                }
                if self.start_check_only(model_key).await {
                    break;
                }
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_millis(200)) => {}
                    _ = wait_for_shutdown(&mut shutdown_rx) => return,
                }
            }
            loop {
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_millis(100)) => {}
                    _ = wait_for_shutdown(&mut shutdown_rx) => return,
                }
                let checking = {
                    let inner = self.inner.lock().await;
                    inner.availability_state(model_key) == "checking"
                };
                if !checking {
                    break;
                }
            }
        }
    }

    pub async fn cancel_download(&self, model_key: usize) -> Result<Value, ApiError> {
        let mut guard = self.inner.lock().await;
        let inner = &mut *guard;
        let Some(job) = inner.prep.as_mut() else {
            return Ok(json!({
                "object": "proxy.download.cancel",
                "model": self.cfg.models[model_key].name,
                "status": "not_running",
            }));
        };
        if job.model != model_key {
            return Err(ApiError::new(
                409,
                "different_download",
                format!(
                    "A download for {} is currently running",
                    self.cfg.models[job.model].name
                ),
            ));
        }
        let previous_stage = match job.stage {
            PrepStage::Cancelling => {
                return Ok(json!({
                    "object": "proxy.download.cancel",
                    "model": self.cfg.models[model_key].name,
                    "status": "cancelling",
                }));
            }
            PrepStage::Checking | PrepStage::Downloading => job.stage,
            PrepStage::Finalizing => {
                return Err(ApiError::new(
                    409,
                    "not_cancellable",
                    "The download can no longer be cancelled",
                ));
            }
        };
        job.stage = PrepStage::Cancelling;
        let cancel = job.cancel.take();
        if let Some(slot) = inner.models.get_mut(model_key) {
            slot.updated_at = now_iso();
        }
        let Some(tx) = cancel else {
            if let Some(job) = inner.prep.as_mut()
                && job.model == model_key
            {
                job.stage = previous_stage;
            }
            if let Some(slot) = inner.models.get_mut(model_key) {
                slot.updated_at = now_iso();
            }
            return Err(ApiError::new(
                409,
                "not_cancellable",
                "The download is already being cancelled",
            ));
        };
        let _ = tx.send(());
        drop(guard);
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

    /// Beendet den globalen Preparation-Job für `model_key` (falls vorhanden),
    /// setzt optional das lokale Ergebnis und räumt den Task-Handle auf.
    pub(super) async fn finish_prep_job(&self, model_key: usize, local: Option<Local>) {
        let mut handle_slot = self.prep_handle.lock().await;
        let mut guard = self.inner.lock().await;
        let inner = &mut *guard;
        if inner.prep.as_ref().map(|j| j.model) == Some(model_key) {
            inner.prep = None;
        }
        if let Some(local) = local {
            inner.set_local(model_key, local);
        }
        if inner.prep.is_none() {
            *handle_slot = None;
        }
    }

    pub(super) async fn mark_available_after_check(&self, model_key: usize) -> bool {
        let mut guard = self.inner.lock().await;
        let inner = &mut *guard;
        let matches_check = inner
            .prep
            .as_ref()
            .is_some_and(|j| j.model == model_key && j.stage == PrepStage::Checking);
        if !matches_check {
            return false;
        }
        inner.prep = None;
        inner.set_local(model_key, Local::Available);
        true
    }

    pub(super) async fn begin_finalizing(&self, model_key: usize) -> bool {
        let mut guard = self.inner.lock().await;
        if guard.lifecycle.is_shutting_down() {
            return false;
        }
        let RouterState { prep, models, .. } = &mut *guard;
        let Some(job) = prep.as_mut() else {
            return false;
        };
        if job.model != model_key
            || !matches!(job.stage, PrepStage::Checking | PrepStage::Downloading)
        {
            return false;
        }
        job.stage = PrepStage::Finalizing;
        if let Some(slot) = models.get_mut(model_key) {
            slot.updated_at = now_iso();
        }
        true
    }

    pub(super) async fn begin_download_after_check(&self, model_key: usize) -> bool {
        let mut guard = self.inner.lock().await;
        if guard.lifecycle.is_shutting_down() {
            return false;
        }
        let RouterState { prep, models, .. } = &mut *guard;
        let Some(job) = prep.as_mut() else {
            return false;
        };
        if job.model != model_key || job.stage != PrepStage::Checking {
            return false;
        }
        job.stage = PrepStage::Downloading;
        job.progress = Some(DownloadProgress::initial());
        job.loading_started = false;
        if let Some(slot) = models.get_mut(model_key) {
            slot.updated_at = now_iso();
        }
        true
    }

    pub(super) async fn observe_download_line(&self, model_key: usize, line: &str) {
        let line = strip_splash_timestamp(line.trim());
        let parsed = parse_download_line(line);
        let lower = line.to_lowercase();
        let starts_loading = lower.starts_with("loading")
            || lower.starts_with("warming up")
            || lower.starts_with("ready");
        if parsed.is_none() && !starts_loading {
            return;
        }
        let mut guard = self.inner.lock().await;
        let inner = &mut *guard;
        let (parsed_percent, updated_at) = {
            let RouterState { prep, models, .. } = inner;
            let Some(job) = prep.as_mut().filter(|j| j.model == model_key) else {
                return;
            };
            if !matches!(
                job.stage,
                PrepStage::Checking | PrepStage::Downloading | PrepStage::Finalizing
            ) {
                return;
            }
            if starts_loading {
                job.loading_started = true;
                if let Some(slot) = models.get_mut(model_key) {
                    slot.updated_at = now_iso();
                }
            }
            let Some(parsed) = parsed.as_ref() else {
                return;
            };
            let now = Instant::now();
            let prev = job.progress.get_or_insert_with(DownloadProgress::initial);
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
            if let Some(slot) = models.get_mut(model_key) {
                slot.updated_at = now_iso();
            }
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

    pub(super) async fn stop_serving_for_download(&self) {
        if self.active_count.load(Ordering::Acquire) > 0 {
            let drain = Duration::from_millis(self.cfg.splash.drain_wait_ms);
            if !drain.is_zero() {
                let deadline = Instant::now() + drain;
                let mut shutdown_rx = self.subscribe_shutdown();
                loop {
                    if self.shutdown_phase().is_shutting_down() {
                        break;
                    }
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
                        _ = wait_for_shutdown(&mut shutdown_rx) => break,
                    }
                }
            }
        }
        if self.child.lock().await.is_some() {
            self.stop_current().await;
        }
    }
}

pub(super) struct ParsedDownload {
    pub(super) repo: String,
    pub(super) done_bytes: f64,
    pub(super) total_bytes: f64,
    pub(super) percent: Option<f64>,
}

/// Splash prefixes its status lines (`Loading · …`, `Warming up · …`,
/// `Ready · …`) with a local `HH:MM:SS ` timestamp.
pub(super) fn strip_splash_timestamp(line: &str) -> &str {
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

pub(super) fn parse_download_line(line: &str) -> Option<ParsedDownload> {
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
