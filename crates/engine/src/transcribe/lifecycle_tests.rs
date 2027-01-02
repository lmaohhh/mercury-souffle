//! Deterministic cache admission checks; authored counters replace model loading.
use super::*;
use std::sync::{
    Barrier,
    atomic::{AtomicUsize, Ordering},
};

#[test]
fn cancelled_mutex_waiter_never_calls_the_loader_or_evicts_the_cache() {
    let cache = Arc::new(Mutex::new(17usize));
    let lease = cache.lock().unwrap();
    let before_lock = Arc::new(Barrier::new(2));
    let calls = Arc::new(AtomicUsize::new(0));
    let cancelled = CancellationToken::new();
    let worker = {
        let (cache, barrier, calls, token) = (
            cache.clone(),
            before_lock.clone(),
            calls.clone(),
            cancelled.clone(),
        );
        std::thread::spawn(move || {
            barrier.wait();
            with_active_cache(&cache, &token, |entry| {
                calls.fetch_add(1, Ordering::SeqCst);
                *entry = 99;
                Ok("must not load".into())
            })
        })
    };
    // The first owner still holds the real mutex. The worker can only cross
    // the production post-lock fence after this cancellation and release.
    before_lock.wait();
    cancelled.cancel();
    drop(lease);
    assert_eq!(worker.join().unwrap().unwrap(), "");
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(*cache.lock().unwrap(), 17);
}

#[test]
fn active_cache_owner_runs_once_and_preserves_typed_loader_errors() {
    let cache = Mutex::new(17usize);
    let token = CancellationToken::new();
    assert_eq!(
        with_active_cache(&cache, &token, |entry| {
            *entry = 23;
            Ok("loaded".into())
        })
        .unwrap(),
        "loaded"
    );
    assert_eq!(*cache.lock().unwrap(), 23);
    let error = with_active_cache(&cache, &token, |_| Err(ModelUnavailable.into())).unwrap_err();
    assert!(error.is::<ModelUnavailable>());
    assert_eq!(*cache.lock().unwrap(), 23);
}
