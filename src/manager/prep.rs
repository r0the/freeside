use super::Manager;
use super::state::{AvailabilityState, DownloadProgress, PrepMode};
use super::supervisor::{line_indicates_missing_model, terminate_process_group};
use crate::logger::Logger;
use crate::stats::now_iso;
use serde_json::{Map, json};
use std::collections::VecDeque;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::{Mutex, oneshot};

fn free_local_port() -> Option<u16> {
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).ok()?;
    listener.local_addr().ok().map(|a| a.port())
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

pub(super) async fn run_prep_process(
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
