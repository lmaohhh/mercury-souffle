//! A foreground request can subscribe before the worker is polled. The
//! database, not this rendezvous, owns the candidate. Cancellation, error,
//! task abort and success all close the same watch channel.
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Mutex,
};
use tokio::sync::watch;

/// Session-scoped registration. The owner decides what makes a request a match.
pub(super) struct Registry<T> {
    running: Mutex<HashMap<PathBuf, (T, watch::Receiver<()>)>>,
}

pub(super) struct Reservation<'a, T> {
    registry: &'a Registry<T>,
    session: PathBuf,
    done: watch::Sender<()>,
}

impl<T: Clone> Registry<T> {
    pub(super) fn new() -> Self {
        Self {
            running: Mutex::new(HashMap::new()),
        }
    }

    pub(super) fn reserve(&self, session: &Path, key: T) -> Option<Reservation<'_, T>> {
        let mut jobs = self.running.lock().ok()?;
        if jobs.contains_key(session) {
            return None;
        }
        let (done, rx) = watch::channel(());
        jobs.insert(session.to_owned(), (key, rx));
        Some(Reservation {
            registry: self,
            session: session.to_owned(),
            done,
        })
    }

    // Clone under the lock. Policy and history checks may do I/O and must not
    // block a different chat from registering or finishing its own request.
    pub(super) fn subscribe(&self, session: &Path) -> Option<(T, watch::Receiver<()>)> {
        self.running.lock().ok()?.get(session).cloned()
    }
}

#[cfg(test)]
impl<T> Reservation<'_, T> {
    pub(super) fn has_waiter(&self) -> bool {
        self.done.receiver_count() > 1
    }
}

impl<T> Drop for Reservation<'_, T> {
    fn drop(&mut self) {
        let mut jobs = self
            .registry
            .running
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        jobs.remove(&self.session);
        self.done.send_replace(());
    }
}
