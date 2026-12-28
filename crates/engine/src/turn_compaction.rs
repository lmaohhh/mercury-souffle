//! A round can ask the provider for a first checkpoint and still need the
//! usual local limits. Only a replayable checkpoint can replace those limits.
use crate::{
    CancellationToken, Event, Session, SessionInput, TurnControls, context, hosted_effects,
    provider::{self, Provider},
    settings::ProfileSettings,
};
use anyhow::Result;
use async_channel::Sender;
use serde_json::Value;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum TurnCompaction {
    Local,
    Replay,
}

impl TurnCompaction {
    pub(super) fn begin(
        session: &Session,
        input: SessionInput,
        controls: &TurnControls,
        provider: &mut Provider,
        budget: usize,
    ) -> Self {
        let eligible = session.settings.compression.enabled
            && session.settings.subscription_compaction
            && session.is_personal(input)
            && !controls.unattended
            && !controls.volatile_history;
        provider.configure_compaction(eligible, budget);
        if provider.can_replay_checkpoint(&session.history) {
            Self::Replay
        } else {
            Self::Local
        }
    }

    pub(super) fn needs_summary(self, size: usize, budget: usize) -> bool {
        self == Self::Local && size > budget
    }

    /// A first request planned for replay must refit if the checkpoint
    /// disappears. The retry already carries the readable transcript.
    pub(super) fn requires_checkpoint(self, retried: bool) -> bool {
        self == Self::Replay && !retried
    }

    /// A retry may use a different route. An opt-out may arrive between
    /// preparing the round and sending it. Both need the readable transcript.
    pub(super) fn for_request(self, provider: &mut Provider, enabled: bool, retried: bool) -> Self {
        if retried || !enabled {
            provider.configure_compaction(false, 0);
            Self::Local
        } else {
            self
        }
    }
}

/// A request that only seals the conversation should not outlast a turn's patience.
const SEAL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(300);

impl Session {
    /// Only the user's own interactive conversation may use the subscription.
    fn is_personal(&self, input: SessionInput) -> bool {
        input == SessionInput::Native && !self.child && !self.scheduled && self.bot_chat.is_none()
    }

    /// Honor an explicit compression request with a subscription checkpoint
    /// when this idle conversation is allowed one. `history` is the copy the
    /// caller commits. It keeps every readable turn and changes only when a
    /// new checkpoint was attached. Anything but `Ok(true)` means the caller
    /// should summarize locally: the route is not eligible, no turn has a
    /// finished reply yet, or the provider did not seal.
    pub async fn seal_history(
        &self,
        history: &mut crate::History,
        config: crate::Config,
        options: crate::models::GenerationOptions,
    ) -> anyhow::Result<bool> {
        let settings = crate::settings::ProfileSettings::load(&self.profile_root)?;
        if !settings.subscription_compaction || !self.is_personal(self.input) {
            return Ok(false);
        }
        // Seal through the newest finished reply. An unanswered tail stays out of the request,
        // so the checkpoint cannot cover what the next request replays after it.
        let Some(settled) = history.settled_prefix() else {
            return Ok(false);
        };
        let mut provider =
            crate::context::open_chat_route(config, &self.profile_root, &self.directory, options)
                .await?;
        let (messages, tools) = self.seal_request(&settled, &provider, &settings)?;
        tokio::time::timeout(SEAL_TIMEOUT, provider.seal(history, messages, &tools)).await?
    }

    /// The messages and tools a seal sends for `settled`: the prompt and tools this
    /// conversation's turns send, so the provider seals the same prefix it has already read.
    pub(crate) fn seal_request(
        &self,
        settled: &crate::History,
        provider: &Provider,
        settings: &crate::settings::ProfileSettings,
    ) -> anyhow::Result<(Vec<serde_json::Value>, Vec<serde_json::Value>)> {
        let route = provider.continuation_route();
        let mut messages =
            crate::provider::conversation_messages(settled, &self.directory, route.as_deref())?;
        let key = crate::prompt_snapshot::scope(&self.directory, &self.profile_root, "native");
        let mut tools = Vec::new();
        if let Some(pinned) = self.store.prompt_snapshot(&key) {
            // No live provider binding during a seal: never replay a revoked provider block.
            let notes = settings.memory_config(false, self.native_enrolled);
            let mut system = pinned.memory_system(&pinned.system, &notes, None);
            crate::redact_system(&mut system, settings.redact_secrets, provider.config());
            messages[0]["content"] = serde_json::Value::String(system);
            tools = pinned.tools;
        }
        let credentials = provider.failed_credentials();
        anyhow::ensure!(
            tools
                .iter()
                .all(|spec| crate::prompt_snapshot::safe_tool_definition(spec, &credentials)),
            "The active provider credential conflicts with a saved tool definition"
        );
        if settings.redact_secrets {
            crate::privacy::redact_messages(&mut messages);
        }
        Ok((messages, tools))
    }

    pub(super) async fn refit_checkpoint(
        &mut self,
        reason: crate::provider::RefitRequired,
        route: &mut Option<String>,
        index: usize,
        provider: &mut Provider,
        messages: &mut Vec<serde_json::Value>,
        tools: &[serde_json::Value],
        budget: usize,
        dispatch_budget: &mut crate::context::SummaryDispatchBudget,
        events: &async_channel::Sender<crate::Event>,
        defer: bool,
    ) -> anyhow::Result<()> {
        if let crate::provider::RefitRequired::Rejected = reason {
            provider.reject_compaction(&mut self.history, route.as_deref());
        }
        provider.configure_compaction(false, 0);
        if reason != crate::provider::RefitRequired::CredentialChanged
            && provider.persistent_turn(tools)
            && *route == provider.continuation_route()
        {
            crate::provider::clear_opaque_replay(messages);
        } else {
            *route = None;
            crate::provider::clear_replay(messages);
        }
        crate::context::shorten_tool_results(messages, tools, budget);
        if TurnCompaction::Local.needs_summary(crate::context::estimate(messages, tools), budget) {
            self.fit_model_messages(
                index,
                provider,
                messages,
                tools,
                budget,
                None,
                dispatch_budget,
                events,
                defer,
            )
            .await?;
        }
        anyhow::ensure!(
            crate::context::estimate(messages, tools) <= budget,
            "The readable turn exceeds the context budget after losing checkpoint replay"
        );
        Ok(())
    }
}

impl Session {
    pub(crate) fn after_compaction(&mut self) {
        self.clear_prompt_cache();
        self.summary_plan = None;
        self.compression.history_changed(true);
    }
    pub(crate) fn automatic_enabled(&self) -> bool {
        self.settings.compression.enabled
            && ProfileSettings::load(&self.profile_root).is_ok_and(|s| s.compression.enabled)
    }
    /// A cold cache can shed old, closed tool groups first. Keep the actual
    /// transcript, live exchange, and warm prefix intact. Hard fit wins over
    /// the pause; a replayable checkpoint has its own size contract.
    pub(crate) async fn round_messages(
        &mut self,
        index: usize,
        provider: &Provider,
        budget: usize,
        size: usize,
        mode: TurnCompaction,
        tools: &[Value],
        system: &str,
        replay: Option<&str>,
        allowance: &mut context::SummaryDispatchBudget,
        events: &Sender<Event>,
        defer: bool,
        cancel: &CancellationToken,
    ) -> Result<Vec<Value>> {
        self.compression.bind(provider.route_identity(), budget);
        let mut rows = provider::conversation_messages(&self.history, &self.directory, replay)?;
        rows[0]["content"] = Value::String(system.to_owned());
        let trigger = context::policy::threshold(budget);
        let pressure = self.compression.pressure(size);
        if !mode.needs_summary(pressure, trigger) || !self.automatic_enabled() {
            return Ok(rows);
        }
        let forced = mode.needs_summary(pressure, budget);
        if self.compression.paused() && !forced {
            return Ok(rows);
        }
        if !self.compression.warm() {
            let before = context::estimate(&rows, tools);
            context::shorten_tool_results(&mut rows, tools, trigger);
            let after = context::estimate(&rows, tools);
            if after < before
                && after <= trigger
                && pressure.saturating_sub(before - after) <= trigger
            {
                return Ok(rows);
            }
        }
        let mut candidate = self.history.clone();
        let changed = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Ok(rows),
            result = context::compress_with_budget(
                &mut candidate, index, provider, budget, self.settings.redact_secrets,
                &self.directory, self.optimization_plugin, allowance,
            ) => result?,
        };
        if changed && !cancel.is_cancelled() && self.automatic_enabled() {
            hosted_effects::check()?;
            rows = provider::conversation_messages(&candidate, &self.directory, replay)?;
            rows[0]["content"] = Value::String(system.to_owned());
            self.history = candidate;
            self.publish(events, defer)?;
            self.after_compaction();
        }
        Ok(rows)
    }
}
