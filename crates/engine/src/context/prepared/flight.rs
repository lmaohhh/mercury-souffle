//! A foreground request can subscribe before the worker is polled. The
//! database, not this rendezvous, owns the candidate. Cancellation, error,
//! task abort and success all close the same watch channel.
use super::*;
use crate::{history::History, provider::Config};
use tokio::sync::{Semaphore, watch};
use tokio_util::sync::CancellationToken;

static SLOTS: Semaphore = Semaphore::const_new(2);
static RUNNING: LazyLock<Mutex<HashMap<PathBuf, Flight>>> = LazyLock::new(Default::default);

#[derive(Clone)]
struct Flight {
    seen: usize,
    route: [u8; 32],
    source: [u8; 32],
    price: Option<Rates>,
    redact: bool,
    lean: bool,
    plugin_only: bool,
    done: watch::Receiver<()>,
}

pub(super) fn source(history: &History, seen: usize, provider: &Provider) -> Option<[u8; 32]> {
    let key = hmac::Key::new(hmac::HMAC_SHA256, &provider.route_identity());
    let mut signer = Signer(hmac::Context::with_key(&key));
    serde_json::to_writer(
        &mut signer,
        &(history.active_summary(), history.turns.get(..seen)?),
    )
    .ok()?;
    signer.0.sign().as_ref().try_into().ok()
}

pub struct ReservedPreparation {
    job: SummaryPreparation,
    guard: Completion,
}
struct Completion {
    session: PathBuf,
    done: watch::Sender<()>,
}

impl SummaryPreparation {
    /// Register before spawn to close the scheduled-but-not-yet-running gap.
    pub fn reserve(mut self) -> Option<ReservedPreparation> {
        let plan = &mut self.plan;
        if plan.source.is_none() {
            let history = crate::history::read_history(&self.session).ok()?;
            plan.source = source(&history, plan.seen, &plan.provider);
        }
        let (done, rx) = watch::channel(());
        let flight = Flight {
            seen: plan.seen,
            route: plan.provider.route_identity(),
            source: plan.source?,
            price: plan.price.clone(),
            redact: plan.redact,
            lean: plan.lean,
            plugin_only: plan.plugin_only,
            done: rx,
        };
        let mut jobs = RUNNING.lock().ok()?;
        if jobs.contains_key(&self.session) {
            return None;
        }
        jobs.insert(self.session.clone(), flight);
        let guard = Completion {
            session: self.session.clone(),
            done,
        };
        Some(ReservedPreparation { job: self, guard })
    }
    pub fn delay(&self) -> Duration {
        self.plan.delay
    }
    /// Reserve and run a preparation without an external scheduler.
    pub async fn run(
        self,
        cancel: CancellationToken,
        authorized: impl Fn(&Config) -> bool,
    ) -> Result<bool> {
        let Some(work) = self.reserve() else {
            return Ok(false);
        };
        work.run(cancel, authorized).await
    }
}
impl SummaryPreparation {
    /// No callback is available for ordinary prepare-ahead. A rolling pass
    /// produces only a *proposal*: the gateway still owns admission and the
    /// atomic writer, and must recheck them after the async call returns.
    pub fn rolling_projection(&self) -> Option<impl FnOnce(&History) -> Option<History> + use<>> {
        if !self.plan.rolling {
            return None;
        }
        let worker = self.plan.provider.summary_worker()?;
        let session = self.session.clone();
        let seen = self.plan.seen;
        let budget = self.plan.budget;
        let redact = self.plan.redact;
        let delay = self.plan.delay;
        Some(move |history: &History| {
            let settings = ProfileSettings::load(&db::place(&session).0).ok()?;
            let cfg = &settings.compression;
            let due = if delay.is_zero() {
                cfg.rolling_summary
            } else {
                stability::idle_due(cfg, delay)
            };
            if !due || seen != history.turns.len() {
                return None;
            }
            let through = history
                .active_summary()
                .map_or(0, |s| s.through)
                .checked_add(1)?;
            let candidate = storage::read(&session).ok()??;
            if candidate.seen != seen || candidate.through != through || candidate.plugin_only {
                return None;
            }
            let mut draft = history.clone();
            candidate
                .apply(
                    &mut draft,
                    seen.checked_sub(1)?,
                    &worker,
                    budget,
                    redact,
                    &session,
                )
                .ok()?
                .then_some(draft)
        })
    }
}

impl ReservedPreparation {
    #[cfg(test)]
    pub(in crate::context::prepared) fn has_waiter(&self) -> bool {
        self.guard.done.receiver_count() > 1
    }
    pub async fn run(
        self,
        cancel: CancellationToken,
        authorized: impl Fn(&Config) -> bool,
    ) -> Result<bool> {
        self.run_guarded(cancel, |config, _| authorized(config))
            .await
    }

    /// `publishing` is false at both admission checks. It is true only for
    /// the already-paid reply; it can never authorize another request.
    pub async fn run_guarded(
        self,
        cancel: CancellationToken,
        authorized: impl Fn(&Config, bool) -> bool,
    ) -> Result<bool> {
        let _slot = tokio::select! { biased;
            _=cancel.cancelled()=>return Ok(false),
            permit=SLOTS.acquire()=>permit?,
        };
        let _guard = self.guard;
        self.job.run_reserved(cancel, authorized).await
    }
}
impl Drop for Completion {
    fn drop(&mut self) {
        let mut jobs = RUNNING
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        jobs.remove(&self.session);
        self.done.send_replace(());
    }
}

pub(super) fn subscribe(
    history: &History,
    provider: &Provider,
    redact: bool,
    session: &Path,
    plugin: bool,
) -> Option<watch::Receiver<()>> {
    let flight = RUNNING.lock().ok()?.get(session)?.clone();
    if flight.route != provider.route_identity()
        || flight.redact != redact
        || (flight.plugin_only && !plugin)
    {
        return None;
    }
    let settings = ProfileSettings::load(&db::place(session).0).ok()?;
    if !eligible(&settings, provider)
        || settings.redact_secrets != redact
        || settings.compression.lean_tail != flight.lean
        || rate(&settings, provider) != flight.price
        || source(history, flight.seen, provider)? != flight.source
    {
        return None;
    }
    Some(flight.done)
}
