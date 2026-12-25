use crate::config::Config;
use crate::logger::Logger;
use crate::shutdown::{ShutdownPhase, shutting_down_error};
use crate::stats::{StatsEngine, start_persistence};
use std::collections::VecDeque;
use std::fs;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use tokio::process::Child;
use tokio::sync::{Mutex, Notify, oneshot, watch};

mod downloads;
mod prep;
mod scheduler;
mod state;
mod status;
mod supervisor;

use self::scheduler::QueueEntry;
use self::state::{Lifecycle, RouterState};

#[allow(unused_imports)]
pub use self::scheduler::{Grant, Lease, QueueKind};
#[allow(unused_imports)]
pub use self::state::{MetricsPatch, Phase, SplashLogLine};

pub struct Manager {
    pub cfg: Arc<Config>,
    pub logger: Logger,
    pub client: reqwest::Client,
    proxy_started_at: String,
    proxy_started_instant: Instant,
    inner: Mutex<RouterState>,
    /// Dedizierte Statistik-Komponente (PLAN §10.1): inkrementelle
    /// Aggregation, begrenzte Persistenz-Queue, kontinuierliche Retention.
    /// Entkoppelt vom `RouterState`-Lock.
    stats: Arc<StatsEngine>,
    queue: Mutex<VecDeque<QueueEntry>>,
    wake: Notify,
    lease_notify: Notify,
    active_count: AtomicUsize,
    child: Mutex<Option<Child>>,
    prep_handle: Mutex<Option<tokio::task::JoinHandle<()>>>,
    operation_lock: Arc<Mutex<()>>,
    shutdown: watch::Sender<ShutdownPhase>,
    _shutdown_keepalive: watch::Receiver<ShutdownPhase>,
    shutdown_finished: AtomicBool,
    serving_pid: AtomicI32,
    prep_pid: AtomicI32,
}

impl Manager {
    pub async fn new(cfg: Arc<Config>, logger: Logger) -> Arc<Self> {
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .expect("http client");
        let stats = Arc::new(StatsEngine::load(
            Some(cfg.splash.stats_file.clone()),
            logger.clone(),
        ));
        // Hintergrund-Writer für stats.jsonl + periodische Retention-Wartung;
        // der Request-Pfad macht keine Dateisystem-I/O mehr unter dem Lock.
        start_persistence(&stats);
        let state = RouterState::new(cfg.models.len());
        let (shutdown, shutdown_keepalive) = watch::channel(ShutdownPhase::Running);
        crate::body::cleanup_stale_spools();
        let mgr = Arc::new(Self {
            cfg,
            logger,
            client,
            proxy_started_at: crate::stats::now_iso(),
            proxy_started_instant: Instant::now(),
            inner: Mutex::new(state),
            stats,
            queue: Mutex::new(VecDeque::new()),
            wake: Notify::new(),
            lease_notify: Notify::new(),
            active_count: AtomicUsize::new(0),
            child: Mutex::new(None),
            prep_handle: Mutex::new(None),
            operation_lock: Arc::new(Mutex::new(())),
            shutdown,
            _shutdown_keepalive: shutdown_keepalive,
            shutdown_finished: AtomicBool::new(false),
            serving_pid: AtomicI32::new(0),
            prep_pid: AtomicI32::new(0),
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
            let mut shutdown_rx = memory_mgr.subscribe_shutdown();
            loop {
                tokio::select! {
                    _ = tokio::time::sleep(std::time::Duration::from_secs(3)) => {}
                    _ = crate::shutdown::wait_for_shutdown(&mut shutdown_rx) => return,
                }
                memory_mgr.sample_memory().await;
            }
        });
        mgr
    }

    pub fn shutdown_phase(&self) -> ShutdownPhase {
        *self.shutdown.borrow()
    }

    pub fn subscribe_shutdown(&self) -> watch::Receiver<ShutdownPhase> {
        self.shutdown.subscribe()
    }

    pub async fn wait_forced(&self) {
        let mut rx = self.subscribe_shutdown();
        crate::shutdown::wait_for_forced(&mut rx).await;
    }

    /// Marks the router as shutting down, cancels an active preparation job
    /// and rejects all queued entries. Idempotent.
    async fn enter_shutdown(&self) -> (Option<oneshot::Sender<()>>, Vec<QueueEntry>) {
        let mut inner = self.inner.lock().await;
        inner.lifecycle = Lifecycle::ShuttingDown;
        let cancel = inner.prep.as_mut().and_then(|job| job.cancel.take());
        // Lock order is always inner -> queue (matches status_snapshot and
        // acquire), so no entry can be enqueued after this drain.
        let mut q = self.queue.lock().await;
        let drained: Vec<QueueEntry> = q.drain(..).collect();
        (cancel, drained)
    }

    async fn deliver_shutdown(
        &self,
        cancel: Option<oneshot::Sender<()>>,
        drained: Vec<QueueEntry>,
    ) {
        if let Some(tx) = cancel {
            let _ = tx.send(());
        }
        for entry in drained {
            let _ = entry.tx.send(Err(shutting_down_error()));
        }
        self.wake.notify_waiters();
        self.lease_notify.notify_waiters();
    }

    /// Enters the graceful shutdown phase. Called immediately on SIGINT or
    /// SIGTERM, before listener tasks are awaited.
    pub async fn begin_shutdown(&self) {
        let (cancel, drained) = self.enter_shutdown().await;
        self.shutdown.send_if_modified(|phase| {
            if *phase == ShutdownPhase::Running {
                *phase = ShutdownPhase::Graceful;
                true
            } else {
                false
            }
        });
        self.deliver_shutdown(cancel, drained).await;
    }

    /// Enters the forced shutdown phase: streams and body reads abort, pending
    /// queue entries are rejected again if any raced in.
    pub async fn force_shutdown(&self) {
        let (cancel, drained) = self.enter_shutdown().await;
        self.shutdown.send_if_modified(|phase| {
            if *phase != ShutdownPhase::Forced {
                *phase = ShutdownPhase::Forced;
                true
            } else {
                false
            }
        });
        self.deliver_shutdown(cancel, drained).await;
    }

    /// Stops Splash, cleans up preparation tasks and removes the state file.
    /// Idempotent and bounded by the configured shutdown timeout.
    pub async fn finish_shutdown(&self) {
        if self.shutdown_finished.swap(true, Ordering::SeqCst) {
            return;
        }
        self.force_shutdown().await;
        // Give request finish/metrics tasks a chance to run before exit.
        tokio::task::yield_now().await;
        // Statistik-Puffer final (bounded) persistieren, bevor der Splash-
        // Stopp startet; der Writer-Task läuft danach nicht mehr.
        self.stats.flush().await;
        let shutdown_timeout = Duration::from_millis(self.cfg.splash.shutdown_timeout_ms);

        let handle = self.prep_handle.lock().await.take();
        if let Some(mut handle) = handle {
            let prep_wait =
                shutdown_timeout.clamp(Duration::from_millis(500), Duration::from_secs(6));
            if tokio::time::timeout(prep_wait, &mut handle).await.is_err() {
                self.logger.warn(
                    "proxy.stop.prep_timeout",
                    "Preparation task did not stop in time; aborting it",
                    serde_json::Map::new(),
                );
                handle.abort();
                let _ = tokio::time::timeout(Duration::from_millis(500), &mut handle).await;
                let prep_pid = self.prep_pid.swap(0, Ordering::AcqRel);
                kill_process_group(prep_pid);
            }
        }

        let lock_wait = shutdown_timeout.clamp(Duration::from_millis(500), Duration::from_secs(5));
        let lock_guard =
            match tokio::time::timeout(lock_wait, self.operation_lock.clone().lock_owned()).await {
                Ok(guard) => Some(guard),
                Err(_) => {
                    self.logger.warn(
                        "proxy.stop.lock_timeout",
                        "Operation lock was still busy during shutdown; continuing cleanup",
                        serde_json::Map::new(),
                    );
                    None
                }
            };
        self.stop_current().await;
        drop(lock_guard);
        let _ = fs::remove_file(&self.cfg.splash.state_file);
        self.logger.info("proxy.stop", "Freeside gestoppt");
    }

    /// Best-effort synchronous cleanup for the hard outer deadline: kills the
    /// tracked Splash process groups and removes the state file.
    pub fn emergency_cleanup(&self) {
        for pid in [
            self.serving_pid.swap(0, Ordering::AcqRel),
            self.prep_pid.swap(0, Ordering::AcqRel),
        ] {
            kill_process_group(pid);
        }
        let _ = fs::remove_file(&self.cfg.splash.state_file);
    }

    #[allow(dead_code)]
    pub async fn shutdown(&self) {
        self.begin_shutdown().await;
        self.finish_shutdown().await;
    }
}

fn kill_process_group(pid: i32) {
    if pid > 1 {
        unsafe {
            libc::kill(-pid, libc::SIGKILL);
            libc::kill(pid, libc::SIGKILL);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{ListenConfig, Model, ShutdownConfig, SplashConfig, WireguardConfig};
    use std::collections::HashMap;
    use std::path::Path;
    use std::sync::Arc;
    use tokio::sync::Barrier;

    fn test_config(dir: &Path) -> Arc<Config> {
        let model = Model {
            key: 0,
            name: "Model-A".into(),
            id: "owner/Model-A".into(),
            aliases: vec![],
            args: vec![],
            env: HashMap::new(),
            created: 0.0,
        };
        let mut by_name = HashMap::new();
        by_name.insert("Model-A".to_string(), 0usize);
        Arc::new(Config {
            config_path: dir.join("config.json"),
            listen: ListenConfig {
                host: "127.0.0.1".into(),
                port: 0,
            },
            wireguard: WireguardConfig {
                enabled: false,
                bind: "127.0.0.1".into(),
                port: 0,
                allowed: vec![],
            },
            splash: SplashConfig {
                command: "true".into(),
                port: 0,
                default_args: vec![],
                env: HashMap::new(),
                api_key: None,
                start_timeout_ms: 1000,
                shutdown_timeout_ms: 500,
                drain_wait_ms: 0,
                log_file: None,
                state_file: dir.join("state.json"),
                stats_file: dir.join("stats.jsonl"),
            },
            max_body_bytes: 1024,
            shutdown: ShutdownConfig { grace_ms: 100 },
            models: vec![model],
            by_name,
            default_model: 0,
        })
    }

    fn test_manager(cfg: Arc<Config>) -> Arc<Manager> {
        let (shutdown, keepalive) = watch::channel(ShutdownPhase::Running);
        Arc::new(Manager {
            cfg,
            logger: Logger::new(None),
            client: reqwest::Client::new(),
            proxy_started_at: String::new(),
            proxy_started_instant: Instant::now(),
            inner: Mutex::new(RouterState::new(1)),
            stats: Arc::new(StatsEngine::in_memory(Logger::new(None))),
            queue: Mutex::new(VecDeque::new()),
            wake: Notify::new(),
            lease_notify: Notify::new(),
            active_count: AtomicUsize::new(0),
            child: Mutex::new(None),
            prep_handle: Mutex::new(None),
            operation_lock: Arc::new(Mutex::new(())),
            shutdown,
            _shutdown_keepalive: keepalive,
            shutdown_finished: AtomicBool::new(false),
            serving_pid: AtomicI32::new(0),
            prep_pid: AtomicI32::new(0),
        })
    }

    #[tokio::test]
    async fn shutdown_rejects_acquires_and_drains_queue() {
        let dir = tempfile::tempdir().unwrap();
        let mgr = test_manager(test_config(dir.path()));
        let mgr2 = mgr.clone();
        let waiter =
            tokio::spawn(async move { mgr2.acquire(0, QueueKind::Request).await.map(|_| ()) });
        for _ in 0..100 {
            if !mgr.queue.lock().await.is_empty() {
                break;
            }
            tokio::task::yield_now().await;
        }
        assert_eq!(mgr.queue.lock().await.len(), 1);

        mgr.begin_shutdown().await;
        assert!(mgr.queue.lock().await.is_empty());
        let err = waiter.await.unwrap().unwrap_err();
        assert_eq!(err.status, 503);
        assert_eq!(err.code.as_deref(), Some("shutting_down"));

        let err = match mgr.acquire(0, QueueKind::Request).await {
            Ok(_) => panic!("acquire must be rejected after shutdown"),
            Err(err) => err,
        };
        assert_eq!(err.status, 503);
        assert_eq!(err.code.as_deref(), Some("shutting_down"));
        assert!(mgr.queue.lock().await.is_empty());
        assert_eq!(mgr.shutdown_phase(), ShutdownPhase::Graceful);
        assert!(mgr.inner.lock().await.lifecycle.is_shutting_down());
    }

    #[tokio::test]
    async fn concurrent_acquires_never_enqueue_after_shutdown() {
        let dir = tempfile::tempdir().unwrap();
        let mgr = test_manager(test_config(dir.path()));
        const N: usize = 32;
        let barrier = Arc::new(Barrier::new(N + 1));
        let mut handles = Vec::new();
        for i in 0..N {
            let mgr = mgr.clone();
            let barrier = barrier.clone();
            handles.push(tokio::spawn(async move {
                barrier.wait().await;
                let kind = if i % 2 == 0 {
                    QueueKind::Request
                } else {
                    QueueKind::Switch
                };
                mgr.acquire(0, kind).await.map(|_| ())
            }));
        }
        barrier.wait().await;
        mgr.begin_shutdown().await;
        for handle in handles {
            let err = handle.await.unwrap().unwrap_err();
            assert_eq!(err.status, 503);
            assert_eq!(err.code.as_deref(), Some("shutting_down"));
        }
        assert!(mgr.queue.lock().await.is_empty());
        assert!(mgr.inner.lock().await.lifecycle.is_shutting_down());
        assert_eq!(mgr.shutdown_phase(), ShutdownPhase::Graceful);
    }

    #[tokio::test]
    async fn shutdown_phases_and_finish_are_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let mgr = test_manager(test_config(dir.path()));
        let state_file = mgr.cfg.splash.state_file.clone();
        std::fs::write(&state_file, b"{}").unwrap();

        mgr.begin_shutdown().await;
        mgr.begin_shutdown().await;
        assert_eq!(mgr.shutdown_phase(), ShutdownPhase::Graceful);
        mgr.force_shutdown().await;
        assert_eq!(mgr.shutdown_phase(), ShutdownPhase::Forced);
        mgr.finish_shutdown().await;
        assert!(!state_file.exists());
        assert_eq!(mgr.shutdown_phase(), ShutdownPhase::Forced);
        // Calling finish again is a no-op and stays bounded.
        tokio::time::timeout(Duration::from_secs(1), mgr.finish_shutdown())
            .await
            .unwrap();
        assert_eq!(mgr.shutdown_phase(), ShutdownPhase::Forced);
    }
}
