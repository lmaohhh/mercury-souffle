//! One selected-route handoff ahead of the next interruption. The stored
//! candidate is auxiliary data. The transcript and its receipts stay authoritative.
use super::*;
use crate::{
    CancellationToken, Event, Session, TurnControls, db,
    prompt_cache::Rates,
    settings::ProfileSettings,
    usage::{self, Usage},
};
use async_channel::Sender;
use ring::hmac;
use serde::{Deserialize, Serialize};
use std::{io::Write, path::PathBuf};
use tokio::sync::{Semaphore, watch};

mod flight;
mod storage;
#[cfg(test)]
mod tests;

const MAX_INPUT_BYTES: usize = 512 * 1024;
const MAX_OUTPUT_BYTES: usize = 8192;
const MAX_ROUTE_INPUT_BYTES: usize = 8 * 1024 * 1024;
const MAX_ROUTE_OUTPUT_BYTES: usize = 256 * 1024;

/// A disabled route and a usable route without a price are distinct.
fn eligible(settings: &ProfileSettings, provider: &Provider) -> bool {
    settings.compression.enabled
        && settings.compression.prepare_ahead
        && settings.openrouter_provider_for(&provider.config().model)
            == provider.options().openrouter_provider
}
fn rate(settings: &ProfileSettings, provider: &Provider) -> Option<Rates> {
    settings
        .prompt_cache_prices
        .iter()
        .find(|price| price.summary_matches(provider.config()))
        .cloned()
}
fn ceiling(price: &Option<Rates>) -> Option<u64> {
    price.as_ref().and_then(|p| p.prepare_summary_budget_micros)
}
pub(crate) struct Plan {
    provider: Provider,
    budget: usize,
    price: Option<Rates>,
    redact: bool,
    seen: usize,
    lean: bool,
    plugin_only: bool,
    rolling: bool,
    delay: Duration,
    source: Option<[u8; 32]>,
}
impl Plan {
    pub(crate) fn eligible_turn(unattended: bool, cancelled: bool, bot_chat: bool) -> bool {
        !unattended && !cancelled && !bot_chat
    }
    fn matches_route(original: &Provider, fresh: &Provider) -> bool {
        fresh.can_prepare_summary() && fresh.route_identity() == original.route_identity()
    }
    fn permits_request(&self, bytes: usize, tokens: usize, limit: u64) -> bool {
        if limit == 0 || tokens.saturating_add(limit as usize) > self.budget {
            return false;
        }
        if !fits_input(bytes) && (self.capped() || bytes > MAX_ROUTE_INPUT_BYTES) {
            return false;
        }
        let Some(cap) = ceiling(&self.price) else {
            return true;
        };
        let Some(price) = self.price.as_ref() else {
            return false;
        };
        let highest = price
            .input
            .max(price.cache_read)
            .max(price.write_5m)
            .max(price.write_1h.unwrap_or_default());
        let upper = (highest * (bytes + 512) as f64 + price.output * limit as f64).ceil() as u64;
        cap != 0 && upper <= cap
    }
    fn permits_result(&self, usage: Usage, limit: u64, micros: u64) -> bool {
        usage.output <= limit && ceiling(&self.price).is_none_or(|cap| cap != 0 && micros <= cap)
    }
    fn capped(&self) -> bool {
        ceiling(&self.price).is_some()
    }
    fn output_cap(&self) -> Option<u64> {
        let selected = self.provider.options().max_output_tokens.map(|n| n as u64);
        if self.capped() {
            Some(selected.unwrap_or(1024).min(1024))
        } else {
            selected
        }
    }
    fn selected(
        provider: &Provider,
        settings: &ProfileSettings,
        budget: usize,
        turn: usize,
    ) -> Option<Self> {
        if turn == 0 || budget == 0 || budget == usize::MAX || !eligible(settings, provider) {
            return None;
        }
        let price = rate(settings, provider);
        if ceiling(&price) == Some(0) {
            return None;
        }
        let worker = provider.summary_worker()?;
        if worker.route_identity() != provider.route_identity() {
            return None;
        }
        Some(Self {
            provider: worker,
            budget,
            price,
            redact: settings.redact_secrets,
            seen: turn.checked_add(1)?,
            lean: settings.compression.lean_tail,
            plugin_only: false,
            rolling: false,
            delay: Duration::ZERO,
            source: None,
        })
    }
    fn for_chat(
        provider: &Provider,
        settings: &ProfileSettings,
        usage: Usage,
        budget: usize,
        turn: usize,
    ) -> Option<Self> {
        let trigger = policy::preparable(usage.prompt(), budget);
        let idle = settings.compression.idle_compact_after_seconds;
        if !trigger && !settings.compression.rolling_summary && idle == 0 {
            return None;
        }
        let mut plan = Self::selected(provider, settings, budget, turn)?;
        plan.rolling = !trigger;
        if plan.rolling && !settings.compression.rolling_summary {
            plan.delay = Duration::from_secs(idle);
        }
        Some(plan)
    }
    /// The optional optimization plugin can veto preparation. Its own
    /// priced policy remains bound to its original route and small cap.
    pub(crate) fn capture(
        plugin: Option<crate::prompt_cache::OptimizationPlugin>,
        provider: &Provider,
        settings: &ProfileSettings,
        usage: Usage,
        budget: usize,
        turn: usize,
    ) -> Option<Self> {
        let used = usage.prompt().saturating_add(usage.output);
        if !(plugin?.prepare_summary)(used, policy::threshold(budget) as u64) {
            return None;
        }
        let mut plan = Self::selected(provider, settings, budget, turn)?;
        if !plan.capped() || !Self::matches_route(provider, &plan.provider) {
            return None;
        }
        plan.plugin_only = true;
        Some(plan)
    }
    pub(crate) fn schedule(
        plugin: Option<crate::prompt_cache::OptimizationPlugin>,
        provider: &Provider,
        settings: &ProfileSettings,
        usage: Usage,
        budget: usize,
        turn: usize,
    ) -> Option<Self> {
        if let Some(policy) = plugin {
            if !(policy.prepare_summary)(
                usage.prompt().saturating_add(usage.output),
                policy::threshold(budget) as u64,
            ) {
                return None;
            }
            if let Some(plan) = Self::capture(plugin, provider, settings, usage, budget, turn) {
                return Some(plan);
            }
        }
        Self::for_chat(provider, settings, usage, budget, turn)
    }
}

static SLOTS: Semaphore = Semaphore::const_new(2);
static RUNNING: LazyLock<flight::Registry<Flight>> = LazyLock::new(flight::Registry::new);

#[derive(Clone)]
struct Flight {
    seen: usize,
    route: [u8; 32],
    source: [u8; 32],
    price: Option<Rates>,
    redact: bool,
    lean: bool,
    plugin_only: bool,
}

fn source_fingerprint(history: &History, seen: usize, provider: &Provider) -> Option<[u8; 32]> {
    let key = hmac::Key::new(hmac::HMAC_SHA256, &provider.route_identity());
    let mut signer = Signer(hmac::Context::with_key(&key));
    serde_json::to_writer(
        &mut signer,
        &(history.active_summary(), history.turns.get(..seen)?),
    )
    .ok()?;
    signer.0.sign().as_ref().try_into().ok()
}

/// A scheduled summary owns its session slot until completion or cancellation.
pub struct ReservedPreparation {
    job: SummaryPreparation,
    guard: flight::Reservation<'static, Flight>,
}

impl SummaryPreparation {
    /// Register before spawn to close the scheduled-but-not-yet-running gap.
    pub fn reserve(mut self) -> Option<ReservedPreparation> {
        let plan = &mut self.plan;
        if plan.source.is_none() {
            let history = crate::history::read_history(&self.session).ok()?;
            plan.source = source_fingerprint(&history, plan.seen, &plan.provider);
        }
        let flight = Flight {
            seen: plan.seen,
            route: plan.provider.route_identity(),
            source: plan.source?,
            price: plan.price.clone(),
            redact: plan.redact,
            lean: plan.lean,
            plugin_only: plan.plugin_only,
        };
        let guard = RUNNING.reserve(&self.session, flight)?;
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
    fn has_waiter(&self) -> bool {
        self.guard.has_waiter()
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

fn subscribe(
    history: &History,
    provider: &Provider,
    redact: bool,
    session: &Path,
    plugin: bool,
) -> Option<watch::Receiver<()>> {
    let (flight, done) = RUNNING.subscribe(session)?;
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
        || source_fingerprint(history, flight.seen, provider)? != flight.source
    {
        return None;
    }
    Some(done)
}

/// Held until the gateway has durably committed a normal operator turn.
pub struct SummaryPreparation {
    plan: Plan,
    // Charge the route that served the reply, not one re-resolved after handoff.
    identity: ModelIdentity,
    session: PathBuf,
    previous: Option<Summary>,
}

impl Session {
    /// A prompt reading covers a single completed request, including tool
    /// rounds. Preparation is admitted only for the final personal reply.
    pub(crate) fn summary_after_reply(
        &mut self,
        provider: &Provider,
        budget: usize,
        index: usize,
        usage: Option<Usage>,
        estimate: usize,
        controls: &TurnControls,
        final_reply: bool,
        cancel: &CancellationToken,
        events: &Sender<Event>,
    ) {
        self.summary_plan = None;
        self.compression.bind(provider.route_identity(), budget);
        if !self.settings.compression.enabled {
            self.compression = Default::default();
            return;
        }
        self.compression.observe(usage, policy::threshold(budget));
        if self.compression.take_warning() {
            let _ = events.try_send(Event::Warning(
                "Context refilled quickly after compression. Automatic summaries are paused; /compress and overflow recovery remain available.".into(),
            ));
        }
        if self.compression.paused()
            || !self.can_retain_prompt(controls, final_reply)
            || !Plan::eligible_turn(
                controls.unattended,
                cancel.is_cancelled(),
                self.bot_chat.is_some(),
            )
            || provider.can_replay_checkpoint(&self.history)
        {
            return;
        }
        let reading = usage.filter(|u| u.prompt() != 0).unwrap_or(Usage {
            input: estimate as u64,
            ..Usage::default()
        });
        self.summary_plan = Plan::schedule(
            self.optimization_plugin,
            provider,
            &self.settings,
            reading,
            budget,
            index,
        )
        .map(Box::new);
    }

    pub fn take_summary_preparation(&mut self) -> Option<SummaryPreparation> {
        let mut plan = *self.summary_plan.take()?;
        let (root, id) = db::place(&self.directory);
        if root != self.profile_root
            || !id.starts_with("sessions/")
            || self.history.turns.len() != plan.seen
            || self.history.turns.last()?.status != Status::Complete
        {
            return None;
        }
        plan.source = source_fingerprint(&self.history, plan.seen, &plan.provider);
        plan.source?;
        Some(SummaryPreparation {
            plan,
            identity: self.effective_route.clone()?,
            session: self.directory.clone(),
            previous: self.history.active_summary().cloned(),
        })
    }
}

struct Request {
    ticket: Vec<u8>,
    messages: Vec<Value>,
    cap: Option<u64>,
    through: usize,
    covered: usize,
    history: History,
}

impl SummaryPreparation {
    fn build(&self) -> Result<Option<Request>> {
        let plan = &self.plan;
        let Some(latest) = plan.seen.checked_sub(1) else {
            return Ok(None);
        };
        let history = crate::read_history(&self.session)?;
        if history.turns.len() != plan.seen
            || (plan.source.is_some()
                && source_fingerprint(&history, plan.seen, &plan.provider) != plan.source)
            || history.active_summary() != self.previous.as_ref()
            || history
                .turns
                .last()
                .is_none_or(|turn| turn.status != Status::Complete)
        {
            return Ok(None);
        }
        let already = self.previous.as_ref().map_or(0, |s| s.through);
        let through = if plan.rolling {
            (already + 1).min(latest)
        } else {
            fold_through(&history, latest, policy::tail(plan.budget, plan.lean))
        };
        if !policy::settled(&history, already, through) {
            return Ok(None);
        }
        if through <= already {
            return Ok(None);
        }
        let mut piece = String::new();
        for turn in &history.turns[already..through] {
            piece.push_str(&describe(turn, &self.session)?);
            piece.push('\n');
            if piece.len() > MAX_ROUTE_INPUT_BYTES {
                return Ok(None);
            }
        }
        let previous = self.previous.as_ref().map_or("", |s| s.text.as_str());
        let messages = handoff::messages(previous, &piece, plan.redact, None);
        let bytes = serde_json::to_vec(&messages)?.len();
        let cap = plan.output_cap();
        // No made-up price, output cap or 1k ceiling on ordinary routes.
        // Reserve room locally even when the wire has no explicit cap.
        let reserve = cap.unwrap_or((plan.budget / 5).clamp(1, 10_000) as u64);
        if !plan.permits_request(bytes, estimate(&messages, &[]), reserve) {
            return Ok(None);
        }
        let covered = covered_tokens(&history, already, through);
        if covered < 2 {
            return Ok(None);
        }
        let Some(ticket) = storage::claim(&self.session, plan.seen)? else {
            return Ok(None);
        };
        Ok(Some(Request {
            ticket,
            messages,
            cap,
            through,
            covered,
            history,
        }))
    }

    fn current(&self) -> bool {
        let (root, _) = db::place(&self.session);
        ProfileSettings::load(&root).is_ok_and(|settings| {
            eligible(&settings, &self.plan.provider)
                && settings.redact_secrets == self.plan.redact
                && settings.compression.lean_tail == self.plan.lean
                && rate(&settings, &self.plan.provider) == self.plan.price
                && self.plan.still_scheduled(&settings)
        })
    }

    /// The durable transcript is reread on a blocking thread, after admission.
    /// A caller may change authorization while the request is running.
    async fn run_reserved(
        self,
        cancel: CancellationToken,
        authorized: impl Fn(&Config, bool) -> bool,
    ) -> Result<bool> {
        if cancel.is_cancelled() || !authorized(&self.plan.provider.turn_config(), false) {
            return Ok(false);
        }
        let (job, request) = tokio::task::spawn_blocking(move || {
            let request = if self.current() {
                self.build()
            } else {
                Ok(None)
            };
            (self, request)
        })
        .await?;
        let Some(request) = request? else {
            return Ok(false);
        };
        let plan = &job.plan;
        let provider = &plan.provider;
        if !authorized(&provider.turn_config(), false) || !job.current() {
            return Ok(false);
        }
        let result = tokio::select! { biased;
            _=cancel.cancelled()=>return Ok(false),
            result=provider.summarize_on_route(&request.messages,request.cap)=>result,
        };
        let (text,output) = match result {
            Ok(output) => output,
            Err(mut error) => {
                if let Some(stopped) = error.downcast_mut::<crate::loop_guard::output::OutputLoop>() {
                    job.account(stopped.usage.take(),request.cap)?;
                }
                return Err(error);
            }
        };
        if !job.account(output.usage, request.cap)?
            || cancel.is_cancelled()
            || !authorized(&provider.turn_config(), true)
            || !job.current()
            || !output.calls.is_empty()
            || !output.final_event
            || output.truncated
            || output.maintenance_error.is_some()
            || !valid_text(&text, request.covered, plan.capped())
        {
            return Ok(false);
        }
        let mut candidate = Candidate {
            seen: plan.seen,
            through: request.through,
            text: text.trim().to_owned(),
            proof: [0; 32],
            lean: plan.lean,
            plugin_only: plan.plugin_only,
        };
        candidate.proof = candidate.sign(
            &request.history,
            provider,
            &plan.price,
            plan.redact,
            &job.session,
        )?;
        storage::publish(&job.session, &request.ticket, &candidate)
    }
    fn account(&self, usage: Option<Usage>, cap: Option<u64>) -> Result<bool> {
        let plan = &self.plan;
        let Some(usage) = usage else {
            return Ok(!plan.capped());
        };
        let micros = plan
            .price
            .as_ref()
            .map(|p| crate::prompt_cache::summary_cost(p, usage));
        usage::append(
            &self.session,
            &usage::Record {
                at_ms: chrono::Utc::now().timestamp_millis(),
                turn: plan.seen - 1,
                model: self.identity.model.clone(),
                route: self.identity.provider.clone(),
                cache_ttl: None,
                keep_alive: false,
                prepared_summary_micros: micros,
                unpriced_preparation: micros.is_none(),
                usage,
            },
        )?;
        Ok(plan.permits_result(usage, cap.unwrap_or(u64::MAX), micros.unwrap_or_default()))
    }
}
impl Plan {
    fn still_scheduled(&self, settings: &ProfileSettings) -> bool {
        if !self.rolling {
            return true;
        }
        if self.delay.is_zero() {
            return settings.compression.rolling_summary;
        }
        stability::idle_due(&settings.compression, self.delay)
    }
}
fn valid_text(text: &str, covered: usize, capped: bool) -> bool {
    if capped {
        return smaller(text, covered);
    }
    !text.trim().is_empty()
        && text.len() <= MAX_ROUTE_OUTPUT_BYTES
        && text.len().div_ceil(4) < covered
}

fn covered_tokens(history: &History, already: usize, through: usize) -> usize {
    history
        .active_summary()
        .map_or(0, |s| s.text.len().div_ceil(4))
        + history.turns[already..through]
            .iter()
            .map(turn_tokens)
            .sum::<usize>()
}

fn fits_input(bytes: usize) -> bool {
    bytes <= MAX_INPUT_BYTES
}

fn smaller(text: &str, covered: usize) -> bool {
    !text.trim().is_empty() && text.len() <= MAX_OUTPUT_BYTES && text.len().div_ceil(4) < covered
}

#[derive(Serialize, Deserialize)]
struct Candidate {
    seen: usize,
    through: usize,
    text: String,
    proof: [u8; 32],
    lean: bool,
    plugin_only: bool,
}

// Stream the original values into the signature, including tool call IDs,
// results, attachment digests and previous summary. Never persist credentials.
struct Signer(hmac::Context);
impl Write for Signer {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.update(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Candidate {
    fn valid_range(&self, turns: usize, running: usize, already: usize) -> bool {
        self.seen <= turns
            && self.through < self.seen
            && self.through <= running
            && self.through > already
    }

    fn sign(
        &self,
        history: &History,
        provider: &Provider,
        price: &Option<Rates>,
        redact: bool,
        session: &Path,
    ) -> Result<[u8; 32]> {
        let key = hmac::Key::new(hmac::HMAC_SHA256, &provider.route_identity());
        let mut signer = Signer(hmac::Context::with_key(&key));
        serde_json::to_writer(
            &mut signer,
            &(
                "prepared-v2",
                self.seen,
                self.lean,
                self.plugin_only,
                session.as_os_str().as_encoded_bytes(),
                price,
                redact,
                self.through,
                history.active_summary(),
                &history.turns[..self.seen],
                &self.text,
            ),
        )?;
        Ok(signer.0.sign().as_ref().try_into().expect("SHA-256"))
    }

    fn apply(
        self,
        history: &mut History,
        running: usize,
        provider: &Provider,
        budget: usize,
        redact: bool,
        session: &Path,
    ) -> Result<bool> {
        let already = history.active_summary().map_or(0, |s| s.through);
        if !self.valid_range(history.turns.len(), running, already)
            || !policy::settled(history, already, self.through)
        {
            return Ok(false);
        }
        let (root, _) = db::place(session);
        let settings = ProfileSettings::load(&root)?;
        let price = rate(&settings, provider);
        if !eligible(&settings, provider)
            || ceiling(&price) == Some(0)
            || settings.redact_secrets != redact
            || self.lean != settings.compression.lean_tail
            || !valid_text(
                &self.text,
                covered_tokens(history, already, self.through),
                ceiling(&price).is_some(),
            )
            || self.sign(history, provider, &price, redact, session)? != self.proof
        {
            return Ok(false);
        }
        if history
            .turns
            .get(running)
            .is_some_and(|t| t.status == Status::Running)
        {
            let tail: usize = history.turns[self.through..].iter().map(turn_tokens).sum();
            if tail.saturating_add(self.text.len().div_ceil(4)) > budget {
                return Ok(false);
            }
        }
        let compressions = history
            .active_summary()
            .map_or(1, |s| s.compressions.max(1).saturating_add(1));
        history.summary = Some(Summary {
            through: self.through,
            text: self.text,
            compressions,
        });
        Ok(true)
    }
}

#[cfg(test)]
pub(super) fn reuse(
    history: &mut History,
    running: usize,
    provider: &Provider,
    budget: usize,
    redact: bool,
    session: &Path,
) -> bool {
    ready(history, running, provider, budget, redact, session, true)
}
fn ready(
    history: &mut History,
    running: usize,
    provider: &Provider,
    budget: usize,
    redact: bool,
    session: &Path,
    plugin: bool,
) -> bool {
    let Ok(Some(candidate)) = storage::read(session) else {
        return false;
    };
    if candidate.plugin_only && !plugin {
        return false;
    }
    candidate
        .apply(history, running, provider, budget, redact, session)
        .unwrap_or(false)
}
/// Subscribe first so a publication racing the database lookup cannot be
/// missed. Only the owner sends; waiters recheck the durable signed result.
pub(super) async fn consume(
    history: &mut History,
    running: usize,
    provider: &Provider,
    budget: usize,
    redact: bool,
    session: &Path,
    plugin: bool,
) -> bool {
    let mut wait = subscribe(history, provider, redact, session, plugin);
    if ready(history, running, provider, budget, redact, session, plugin) {
        return true;
    }
    let Some(rx) = wait.as_mut() else {
        return false;
    };
    let _ = tokio::time::timeout(SUMMARY_TIMEOUT, rx.changed()).await;
    ready(history, running, provider, budget, redact, session, plugin)
}

/// Retire pending work when a chat changes its selected provider or model.
pub fn discard_prepared_summary(session: &Path) -> Result<()> {
    storage::invalidate(session)
}
