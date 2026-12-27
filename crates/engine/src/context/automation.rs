//! A local estimate can justify token fitting. Only a provider error can
//! justify a turn-limit retry. Never mix the two or use transcript length.
use super::{
    CancellationToken, Event, Provider, Session, SummaryDispatchBudget, TurnCompaction, TurnControls,
    policy, prepared::Plan, provider, settings::ProfileSettings, stability::Watch,
};
use crate::{hosted_effects, usage::Usage};
use anyhow::Result;
use async_channel::Sender;
use serde_json::Value;
use std::time::{Duration, Instant};

#[derive(Default)]
pub(crate) struct State {
    route: Option<([u8; 32], usize)>,
    watch: Watch,
    last_prompt: usize,
    cached_at: Option<Instant>,
}
impl State {
    fn bind(&mut self, route: [u8; 32], budget: usize) {
        if self.route != Some((route, budget)) {
            self.watch.reset();
            self.cached_at = None;
            self.last_prompt = 0;
            self.route = Some((route, budget));
        }
    }
    fn warm(&self) -> bool {
        self.cached_at
            .is_some_and(|at| at.elapsed() < Duration::from_secs(300))
    }
    fn observe(&mut self, usage: Option<Usage>, trigger: usize) {
        self.last_prompt = usage.map_or(0, |u| usize::try_from(u.prompt()).unwrap_or(usize::MAX));
        self.cached_at = usage.filter(|u| u.cache_read != 0).map(|_| Instant::now());
        self.watch.note_request(self.last_prompt, trigger);
    }
    /// A gateway-owned commit can replace history while the engine is idle.
    /// Preserve refill strikes for a committed summary; other transcript edits
    /// start a fresh observation window.
    pub(crate) fn history_changed(&mut self, compacted: bool) {
        if compacted {
            self.watch.note_compaction();
            self.cached_at = None;
            self.last_prompt = 0;
        } else {
            *self = Self::default();
        }
    }
}
impl Session {
    pub(crate) fn after_compaction(&mut self) {
        self.clear_prompt_cache();
        self.summary_plan = None;
        self.compression.watch.note_compaction();
        self.compression.cached_at = None;
        self.compression.last_prompt = 0;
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
        allowance: &mut SummaryDispatchBudget,
        events: &Sender<Event>,
        defer: bool,
        cancel: &CancellationToken,
    ) -> Result<Vec<Value>> {
        self.compression.bind(provider.route_identity(), budget);
        let mut rows = provider::conversation_messages(&self.history, &self.directory, replay)?;
        rows[0]["content"] = Value::String(system.to_owned());
        let trigger = policy::threshold(budget);
        let pressure = size.max(self.compression.last_prompt);
        if !mode.needs_summary(pressure, trigger) || !self.automatic_enabled() {
            return Ok(rows);
        }
        let forced = mode.needs_summary(pressure, budget);
        if self.compression.watch.paused() && !forced {
            return Ok(rows);
        }
        if !self.compression.warm() {
            let before = super::estimate(&rows, tools);
            super::shorten_tool_results(&mut rows, tools, trigger);
            let after = super::estimate(&rows, tools);
            if after < before
                && after <= trigger
                && pressure.saturating_sub(before - after) <= trigger
            {
                return Ok(rows);
            }
        }
        let mut candidate = self.history.clone();
        let changed = tokio::select! {biased;
            _=cancel.cancelled()=>return Ok(rows),
            result=super::compress_with_budget(&mut candidate,index,provider,budget,self.settings.redact_secrets,
                &self.directory,self.optimization_plugin,allowance)=>result?,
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
            self.compression = State::default();
            return;
        }
        self.compression.observe(usage, policy::threshold(budget));
        if self.compression.watch.take_warning() {
            let _=events.try_send(Event::Warning("Context refilled quickly after compression. Automatic summaries are paused; /compress and overflow recovery remain available.".into()));
        }
        if self.compression.watch.paused()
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
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_committed_summary_preserves_refill_brakes_until_an_unrelated_edit() {
        let mut state = State::default();
        state.bind([1; 32], 750_000);
        let threshold = super::policy::threshold(750_000);
        for _ in 0..2 {
            state.watch.note_compaction();
            state.observe(
                Some(Usage {
                    input: threshold as u64,
                    ..Default::default()
                }),
                threshold,
            );
        }
        assert!(state.watch.paused());
        state.history_changed(true);
        assert!(state.watch.paused());
        state.history_changed(false);
        assert!(!state.watch.paused());
    }

    #[test]
    fn unmetered_estimates_are_not_provider_refill_verdicts() {
        let mut state = State::default();
        let trigger = super::policy::threshold(750_000);
        for _ in 0..4 {
            state.watch.note_compaction();
            state.observe(None, trigger);
            state.observe(
                Some(Usage {
                    input: 400_000,
                    ..Default::default()
                }),
                trigger,
            );
        }
        assert!(!state.watch.paused());
        assert!(!state.warm());
        for _ in 0..2 {
            state.watch.note_compaction();
            state.observe(
                Some(Usage {
                    input: 1,
                    cache_read: 350_000,
                    ..Default::default()
                }),
                trigger,
            );
        }
        assert!(state.warm());
        assert!(state.watch.paused());
        assert!(state.watch.take_warning());
        assert!(!state.watch.take_warning());
    }
    #[test]
    fn a_new_route_or_window_does_not_inherit_a_blocked_probe() {
        let mut state = State::default();
        state.bind([1; 32], 750_000);
        for _ in 0..2 {
            state.watch.note_compaction();
            state.observe(
                Some(Usage {
                    input: 350_000,
                    ..Default::default()
                }),
                350_000,
            );
        }
        state.bind([1; 32], 750_000);
        assert!(state.watch.paused());
        state.bind([2; 32], 750_000);
        assert!(!state.watch.paused());
        assert_eq!(state.last_prompt, 0);
    }
}
