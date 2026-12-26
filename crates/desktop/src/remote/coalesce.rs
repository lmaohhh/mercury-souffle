//! Identical in-flight resume fetches share one request, and its result reaches every waiter.
//!
//! A burst of resume events for the same conversation used to launch overlapping fetches, each
//! an RPC round trip and a snapshot parse when it landed. Concurrent waiters on the same
//! conversation and mode now attach to one leader: the leader runs the request, every waiter
//! receives the outcome in the order its own task asked for it, and a completed fetch frees
//! the key so a later resume fetches fresh. Test builds fetch inline instead, so fixtures can
//! keep counting one request per call (see `Connection::resume`).
use serde_json::Value;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, Weak},
};
use tokio::sync::watch;

/// The fetch's outcome, delivered to every waiter alike: the snapshot, or the refusal.
type Outcome = Result<Value, String>;

/// What a waiter watches: `None` until the leader's fetch lands, then the shared outcome.
type Shared = watch::Receiver<Option<Outcome>>;

/// The caller running the shared request. Dropping it mid-flight (a cancelled resume) closes
/// the channel, which tells every waiter to take the fetch over instead of waiting forever.
struct Leader {
    state: ResumeFetches,
    key: (String, bool),
    /// Held for the fetch's lifetime so the map entry stays followable; once the leader lets
    /// go, the weak entry is dead and the next caller starts a fresh fetch.
    shared: Arc<Shared>,
    sender: watch::Sender<Option<Outcome>>,
}

impl Leader {
    /// Publish the outcome to every waiter, then free the key. The send comes first: a waiter
    /// that attached before this point already holds its receiver and must see the value.
    fn complete(self, result: &Outcome) {
        let _ = self.sender.send(Some(result.clone()));
        let mut inflight = self.state.inner.lock().unwrap();
        let current = inflight.get(&self.key).and_then(|entry| entry.upgrade());
        if current.is_some_and(|entry| Arc::ptr_eq(&entry, &self.shared)) {
            inflight.remove(&self.key);
        }
    }
}

/// In-flight fetches by conversation and detach mode. A `Weak` entry expires with its leader,
/// so a cancelled fetch never blocks the key: the next caller simply starts over.
#[derive(Clone, Default)]
pub(super) struct ResumeFetches {
    inner: Arc<Mutex<HashMap<(String, bool), Weak<Shared>>>>,
}

impl ResumeFetches {
    /// Run `fetch` once per in-flight key: the first caller leads, later identical calls wait
    /// for the same outcome. Waiters re-elect a new leader if the current one is cancelled.
    pub(super) async fn share(
        &self,
        key: (String, bool),
        fetch: impl std::future::Future<Output = Outcome>,
    ) -> Outcome {
        enum Role {
            Leader(Leader),
            Follower(Shared),
        }
        loop {
            let role = {
                let mut inflight = self.inner.lock().unwrap();
                match inflight.get(&key).and_then(|entry| entry.upgrade()) {
                    Some(shared) => Role::Follower((*shared).clone()),
                    None => {
                        let (sender, shared) = watch::channel(None);
                        let shared = Arc::new(shared);
                        inflight.insert(key.clone(), Arc::downgrade(&shared));
                        Role::Leader(Leader { state: self.clone(), key: key.clone(), shared, sender })
                    }
                }
            };
            match role {
                Role::Leader(leader) => {
                    let result = fetch.await;
                    leader.complete(&result);
                    return result;
                }
                // The prototype receiver is never polled, so a value the leader sent before
                // this waiter attached still reads as new here; no result can be missed.
                Role::Follower(mut shared) => match shared.changed().await {
                    Ok(()) => {
                        if let Some(result) = shared.borrow().clone() {
                            return result;
                        }
                    }
                    // The leader's resume was cancelled: loop and fetch afresh so this waiter
                    // is never dropped.
                    Err(_) => {}
                },
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iced::futures::poll;
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;
    use tokio::time::timeout;

    /// A mutant that stops a result from reaching a waiter must fail a bounded wait, not hang
    /// the harness.
    async fn waited(future: impl std::future::Future<Output = Outcome>) -> Outcome {
        timeout(Duration::from_secs(5), future).await.expect("the shared fetch delivers to every waiter")
    }

    #[tokio::test]
    async fn two_simultaneous_resume_fetches_share_one_request_and_both_receive_the_payload() {
        let fetches = ResumeFetches::default();
        let calls = Arc::new(AtomicUsize::new(0));
        let (release_tx, release_rx) = tokio::sync::oneshot::channel::<()>();
        let key = ("chat".to_owned(), false);

        let mut leader = Box::pin(fetches.share(key.clone(), {
            let calls = calls.clone();
            async move {
                calls.fetch_add(1, Ordering::SeqCst);
                release_rx.await.unwrap();
                Ok(json!({"session_id":"chat","messages":[{"role":"tool","content":"result"}]}))
            }
        }));
        assert!(poll!(&mut leader).is_pending(), "the only request is parked mid-flight");
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        let mut follower = Box::pin(fetches.share(key.clone(), async {
            panic!("a waiter on the shared fetch must not issue its own request")
        }));
        assert!(poll!(&mut follower).is_pending(), "the second resume waits on the first");
        assert_eq!(calls.load(Ordering::SeqCst), 1, "two resume events, one request");

        release_tx.send(()).unwrap();
        let payload = waited(leader).await.unwrap();
        let shared = waited(follower).await.unwrap();
        assert_eq!(shared, payload, "every waiter receives the same payload");
        assert_eq!(payload["messages"][0]["content"], "result");

        // A completed fetch frees its key, so a later resume fetches fresh.
        let fresh = fetches
            .share(key, {
                let calls = calls.clone();
                async move {
                    calls.fetch_add(1, Ordering::SeqCst);
                    Ok(json!({"session_id":"chat","revision":2}))
                }
            })
            .await
            .unwrap();
        assert_eq!(fresh["revision"], 2);
        assert_eq!(calls.load(Ordering::SeqCst), 2, "the key freed for a fresh fetch");
    }

    #[tokio::test]
    async fn only_identical_in_flight_fetches_share() {
        let fetches = ResumeFetches::default();
        let calls = Arc::new(AtomicUsize::new(0));
        let fetch = |value: &'static str| {
            let calls = calls.clone();
            async move {
                calls.fetch_add(1, Ordering::SeqCst);
                std::future::pending::<()>().await;
                Ok(json!(value))
            }
        };
        let mut detach = Box::pin(fetches.share(("chat".to_owned(), true), fetch("a")));
        let mut plain = Box::pin(fetches.share(("chat".to_owned(), false), fetch("b")));
        let mut other = Box::pin(fetches.share(("other".to_owned(), false), fetch("c")));
        assert!(poll!(&mut detach).is_pending());
        assert!(poll!(&mut plain).is_pending());
        assert!(poll!(&mut other).is_pending());
        assert_eq!(calls.load(Ordering::SeqCst), 3, "another conversation or mode fetches for itself");
    }

    #[tokio::test]
    async fn a_cancelled_fetch_hands_the_waiter_a_fresh_result() {
        let fetches = ResumeFetches::default();
        let key = ("chat".to_owned(), false);
        let (_release_tx, release_rx) = tokio::sync::oneshot::channel::<()>();

        let mut leader = Box::pin(fetches.share(key.clone(), async move {
            release_rx.await.unwrap();
            Ok(json!({"session_id":"chat","from":"first"}))
        }));
        assert!(poll!(&mut leader).is_pending(), "the first fetch is mid-flight");

        let mut waiter = Box::pin(fetches.share(key, async {
            Ok(json!({"session_id":"chat","from":"waiter"}))
        }));
        assert!(poll!(&mut waiter).is_pending(), "the waiter is parked on the shared fetch");

        // Cancelling the leader must never strand or drop the waiter.
        drop(leader);
        let result = waited(waiter).await.unwrap();
        assert_eq!(
            result,
            json!({"session_id":"chat","from":"waiter"}),
            "the waiter re-issues the fetch it was waiting on"
        );
    }
}
