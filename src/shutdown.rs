use crate::error::ApiError;
use tokio::sync::watch;

/// Phases of the bounded shutdown sequence.
///
/// The manager keeps `RouterState.lifecycle` as the persisted truth for
/// status/API output; this watch channel carries the phase to request handlers
/// and background tasks so they can cancel promptly without polling.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShutdownPhase {
    Running,
    Graceful,
    Forced,
}

impl ShutdownPhase {
    pub fn is_shutting_down(self) -> bool {
        !matches!(self, ShutdownPhase::Running)
    }

    pub fn is_forced(self) -> bool {
        matches!(self, ShutdownPhase::Forced)
    }
}

pub fn shutting_down_error() -> ApiError {
    ApiError::new(503, "shutting_down", "freeside is shutting down")
}

/// Waits until the phase leaves `Running` (or the channel closes).
pub async fn wait_for_shutdown(rx: &mut watch::Receiver<ShutdownPhase>) -> ShutdownPhase {
    loop {
        let phase = *rx.borrow_and_update();
        if phase.is_shutting_down() {
            return phase;
        }
        if rx.changed().await.is_err() {
            return ShutdownPhase::Forced;
        }
    }
}

/// Waits until the phase becomes `Forced` (or the channel closes).
pub async fn wait_for_forced(rx: &mut watch::Receiver<ShutdownPhase>) -> ShutdownPhase {
    loop {
        let phase = *rx.borrow_and_update();
        if phase.is_forced() {
            return phase;
        }
        if rx.changed().await.is_err() {
            return ShutdownPhase::Forced;
        }
    }
}
