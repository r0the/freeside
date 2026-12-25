use super::Manager;
use super::prep::run_prep_process;
use super::state::{
    ActiveDownload, AvailabilityState, DownloadProgress, ModelAvailability, Phase, PrepMode,
};
use crate::error::ApiError;
use crate::logger::Logger;
use crate::stats::now_iso;
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use tokio::sync::oneshot;

impl Manager {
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

    pub(super) async fn startup_check_loop(self: Arc<Self>) {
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

    pub(super) async fn clear_download_job(&self, model_key: usize) {
        let mut slot = self.download_job.lock().await;
        if slot.as_ref().map(|j| j.model_key) == Some(model_key) {
            *slot = None;
        }
    }

    pub(super) async fn set_availability(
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

    pub(super) async fn mark_available_after_check(&self, model_key: usize) -> bool {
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

    pub(super) async fn begin_finalizing(&self, model_key: usize) -> bool {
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

    pub(super) async fn stop_serving_for_download(&self) {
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
