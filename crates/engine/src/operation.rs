use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU64, Ordering},
};

use tracing::Span;

static NEXT_OPERATION_ID: AtomicU64 = AtomicU64::new(1);

pub(crate) fn operation_span(kind: &'static str) -> Span {
    let id = NEXT_OPERATION_ID.fetch_add(1, Ordering::Relaxed);
    tracing::info_span!("operation", kind, id)
}

#[derive(Clone, Debug, Default)]
pub struct CancellationToken(Arc<AtomicBool>);

impl CancellationToken {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProgressStage {
    Receiving,
    Resolving,
    CheckingOut,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Progress {
    pub stage: ProgressStage,
    pub completed: u64,
    pub total: u64,
    pub received_bytes: u64,
}

impl Progress {
    pub(crate) fn transfer(stats: &git2::Progress<'_>) -> Self {
        let received_bytes = count(stats.received_bytes());
        let objects_done = stats.received_objects() == stats.total_objects();
        if objects_done && stats.total_deltas() > 0 {
            Self {
                stage: ProgressStage::Resolving,
                completed: count(stats.indexed_deltas()),
                total: count(stats.total_deltas()),
                received_bytes,
            }
        } else {
            Self {
                stage: ProgressStage::Receiving,
                completed: count(stats.received_objects()),
                total: count(stats.total_objects()),
                received_bytes,
            }
        }
    }

    pub(crate) fn checkout(completed: usize, total: usize) -> Self {
        Self {
            stage: ProgressStage::CheckingOut,
            completed: count(completed),
            total: count(total),
            received_bytes: 0,
        }
    }
}

fn count(value: usize) -> u64 {
    u64::try_from(value).unwrap_or(u64::MAX)
}
