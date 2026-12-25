use crate::config::Config;
use crate::logger::Logger;
use crate::stats::{Counter, StatsStore, now_iso};
use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;
use std::sync::atomic::AtomicUsize;
use std::time::{Duration, Instant};
use tokio::process::Child;
use tokio::sync::{Mutex, Notify};

mod downloads;
mod prep;
mod scheduler;
mod state;
mod status;
mod supervisor;

use self::scheduler::QueueEntry;
use self::state::{ActiveDownload, Inner, ModelAvailability, SplashLog};

#[allow(unused_imports)]
pub use self::scheduler::{Grant, Lease, QueueKind};
#[allow(unused_imports)]
pub use self::state::{AvailabilityState, MetricsPatch, Phase, SplashLogLine};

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
}
