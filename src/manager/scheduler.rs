use super::Manager;
use crate::error::ApiError;
use crate::logger::Logger;
use crate::shutdown::{shutting_down_error, wait_for_shutdown};
use serde_json::{Map, json};
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use tokio::sync::oneshot;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueueKind {
    Request,
    Switch,
}

pub(super) struct QueueEntry {
    pub(super) model: usize,
    pub(super) kind: QueueKind,
    pub(super) previous_model: Option<String>,
    pub(super) created_at: Instant,
    pub(super) tx: oneshot::Sender<Result<Grant, ApiError>>,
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

impl Manager {
    pub async fn acquire(
        self: &Arc<Self>,
        model: usize,
        kind: QueueKind,
    ) -> Result<Grant, ApiError> {
        let mut shutdown_rx = self.subscribe_shutdown();
        let rx = {
            let mut inner = self.inner.lock().await;
            if inner.lifecycle.is_shutting_down() {
                return Err(shutting_down_error());
            }
            inner.next_queue_id += 1;
            let previous_model = inner
                .serving
                .current_model()
                .map(|k| self.cfg.models[k].name.clone());
            let (tx, rx) = oneshot::channel();
            // Keep inner locked across the queue push so begin/force_shutdown
            // (which holds inner while draining) cannot interleave: no entry
            // can be added after shutdown starts.
            let mut q = self.queue.lock().await;
            q.push_back(QueueEntry {
                model,
                kind,
                previous_model,
                created_at: Instant::now(),
                tx,
            });
            drop(q);
            drop(inner);
            self.wake.notify_one();
            rx
        };
        let result = tokio::select! {
            res = rx => match res {
                Ok(res) => res,
                Err(_) => Err(shutting_down_error()),
            },
            _ = wait_for_shutdown(&mut shutdown_rx) => Err(shutting_down_error()),
        };
        match result {
            Ok(grant) => {
                if self.shutdown_phase().is_shutting_down() {
                    drop(grant);
                    return Err(shutting_down_error());
                }
                Ok(grant)
            }
            Err(err) => Err(err),
        }
    }

    async fn drain_queue_with_error(&self, err: ApiError) {
        let drained: Vec<QueueEntry> = {
            let mut q = self.queue.lock().await;
            q.drain(..).collect()
        };
        for entry in drained {
            let _ = entry.tx.send(Err(err.clone()));
        }
    }

    pub(super) async fn scheduler_loop(self: Arc<Self>) {
        let mut shutdown_rx = self.subscribe_shutdown();
        loop {
            if self.shutdown_phase().is_shutting_down() {
                self.drain_queue_with_error(shutting_down_error()).await;
                return;
            }
            let front_model = loop {
                if self.shutdown_phase().is_shutting_down() {
                    self.drain_queue_with_error(shutting_down_error()).await;
                    return;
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
                tokio::select! {
                    _ = self.wake.notified() => {}
                    _ = wait_for_shutdown(&mut shutdown_rx) => {
                        self.drain_queue_with_error(shutting_down_error()).await;
                        return;
                    }
                }
            };

            let current_ready = {
                let inner = self.inner.lock().await;
                inner.serving.ready_model()
            };

            if current_ready == Some(front_model) {
                // Serve all consecutive queue entries for this model.
                loop {
                    if self.shutdown_phase().is_shutting_down() {
                        self.drain_queue_with_error(shutting_down_error()).await;
                        return;
                    }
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
                    if self.shutdown_phase().is_shutting_down() {
                        self.drain_queue_with_error(shutting_down_error()).await;
                        return;
                    }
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

    pub(super) async fn is_shutting_down(&self) -> bool {
        self.inner.lock().await.lifecycle.is_shutting_down()
    }

    async fn switch_to(self: &Arc<Self>, target: usize) -> Result<(), ApiError> {
        let mut shutdown_rx = self.subscribe_shutdown();
        loop {
            if self.shutdown_phase().is_shutting_down() {
                return Err(shutting_down_error());
            }
            let checking = {
                let inner = self.inner.lock().await;
                inner.is_checking(target)
            };
            if !checking {
                break;
            }
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_millis(100)) => {}
                _ = wait_for_shutdown(&mut shutdown_rx) => return Err(shutting_down_error()),
            }
        }
        let _operation = tokio::select! {
            guard = self.operation_lock.clone().lock_owned() => guard,
            _ = wait_for_shutdown(&mut shutdown_rx) => return Err(shutting_down_error()),
        };
        if self.shutdown_phase().is_shutting_down() {
            return Err(shutting_down_error());
        }
        if let Some(err) = self.model_unavailable_error(target).await {
            return Err(err);
        }
        let previous = {
            let mut inner = self.inner.lock().await;
            if inner.lifecycle.is_shutting_down() || self.shutdown_phase().is_shutting_down() {
                return Err(shutting_down_error());
            }
            inner.pending_switch = Some(target);
            inner.serving.current_model()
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

        let outcome: Result<(), ApiError> = async {
            if previous.is_some() && self.active_count.load(Ordering::Acquire) > 0 {
                let drain = Duration::from_millis(self.cfg.splash.drain_wait_ms);
                if !drain.is_zero() {
                    let deadline = Instant::now() + drain;
                    loop {
                        if self.shutdown_phase().is_shutting_down() {
                            return Err(shutting_down_error());
                        }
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
                            _ = wait_for_shutdown(&mut shutdown_rx) => {
                                return Err(shutting_down_error());
                            }
                        }
                    }
                }
            }

            if self.shutdown_phase().is_shutting_down() {
                return Err(shutting_down_error());
            }
            if previous.is_some() || self.child.lock().await.is_some() {
                self.stop_current().await;
            }
            if self.shutdown_phase().is_shutting_down() {
                return Err(shutting_down_error());
            }

            match self.start_model(target).await {
                Ok(()) => {
                    let elapsed = switch_started.elapsed().as_millis() as u64;
                    let mut inner = self.inner.lock().await;
                    inner.last_switch_ms = Some(elapsed);
                    inner.last_model = previous;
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
                Err(super::supervisor::StartFailure::Shutdown) => Err(shutting_down_error()),
                Err(super::supervisor::StartFailure::Message(message)) => {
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
        .await;

        {
            let mut inner = self.inner.lock().await;
            inner.pending_switch = None;
        }
        outcome
    }
}
