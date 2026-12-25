use crate::config::Config;
use crate::logger::Logger;
use crate::stats::StatsStore;
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::AtomicUsize;
use std::time::Instant;
use tokio::process::Child;
use tokio::sync::{Mutex, Notify};

mod downloads;
mod prep;
mod scheduler;
mod state;
mod status;
mod supervisor;

use self::scheduler::QueueEntry;
use self::state::RouterState;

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
    queue: Mutex<VecDeque<QueueEntry>>,
    wake: Notify,
    lease_notify: Notify,
    active_count: AtomicUsize,
    child: Mutex<Option<Child>>,
    prep_handle: Mutex<Option<tokio::task::JoinHandle<()>>>,
    operation_lock: Arc<Mutex<()>>,
}

impl Manager {
    pub async fn new(cfg: Arc<Config>, logger: Logger) -> Arc<Self> {
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .expect("http client");
        let stats_store = StatsStore::load(Some(cfg.splash.stats_file.clone()));
        let state = RouterState::new(cfg.models.len(), stats_store);
        let mgr = Arc::new(Self {
            cfg,
            logger,
            client,
            proxy_started_at: crate::stats::now_iso(),
            proxy_started_instant: Instant::now(),
            inner: Mutex::new(state),
            queue: Mutex::new(VecDeque::new()),
            wake: Notify::new(),
            lease_notify: Notify::new(),
            active_count: AtomicUsize::new(0),
            child: Mutex::new(None),
            prep_handle: Mutex::new(None),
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
                tokio::time::sleep(std::time::Duration::from_secs(3)).await;
                memory_mgr.sample_memory().await;
            }
        });
        mgr
    }
}
