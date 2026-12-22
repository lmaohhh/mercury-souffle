//! Test-only counters for the locked catalog path, isolated per test thread.
use std::{
    cell::RefCell,
    time::{Duration, Instant},
};

#[derive(Debug)]
pub(super) struct CatalogMetrics {
    pub reads: usize,
    pub row_json_parses: usize,
    pub row_materializations: usize,
    pub directory_checks: usize,
    pub discarded_head_records: usize,
    pub serialized_records: usize,
    pub serialized_bytes: usize,
    pub lock_holds: usize,
    pub lock_held: Duration,
}

const EMPTY: CatalogMetrics = CatalogMetrics {
    reads: 0,
    row_json_parses: 0,
    row_materializations: 0,
    directory_checks: 0,
    discarded_head_records: 0,
    serialized_records: 0,
    serialized_bytes: 0,
    lock_holds: 0,
    lock_held: Duration::ZERO,
};

std::thread_local! {
    static METRICS: RefCell<CatalogMetrics> = const { RefCell::new(EMPTY) };
}

pub(super) fn record(update: impl FnOnce(&mut CatalogMetrics)) {
    METRICS.with(|metrics| update(&mut metrics.borrow_mut()));
}

pub(super) fn take() -> CatalogMetrics {
    METRICS.with(|metrics| std::mem::replace(&mut *metrics.borrow_mut(), EMPTY))
}

/// Time between acquiring the lock and returning from the protected work, excluding lock wait.
pub(super) struct HoldTimer(Instant);

impl HoldTimer {
    pub(super) fn start() -> Self {
        Self(Instant::now())
    }
}

impl Drop for HoldTimer {
    fn drop(&mut self) {
        let elapsed = self.0.elapsed();
        record(|metrics| {
            metrics.lock_holds += 1;
            metrics.lock_held += elapsed;
        });
    }
}
