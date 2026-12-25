use super::Manager;
use super::state::{AvailabilityState, ModelHistoryEntry, Phase, SplashLog, SplashLogLine};
use super::status::observe_splash_line;
use crate::config::is_valid_splash_alias_name;
use crate::error::ApiError;
use crate::logger::Logger;
use crate::stats::now_iso;
use serde_json::{Map, Value, json};
use std::collections::HashSet;
use std::fs;
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};

const SPLASH_LOG_MAX_LINES: usize = 100_000;

impl Manager {
    pub(super) async fn cleanup_stale(&self) {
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

    pub(super) async fn stop_current(&self) {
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

    pub(super) async fn start_model(self: &Arc<Self>, model_key: usize) -> Result<(), String> {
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

pub(super) fn line_indicates_missing_model(line: &str) -> bool {
    let lower = line.to_lowercase();
    lower.contains("hf_hub_offline")
        || lower.contains("not installed")
        || lower.contains("not available locally")
        || lower.contains("model is missing")
        || lower.contains("no local model")
}

pub(super) async fn terminate_process_group(child: &mut Child) {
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
