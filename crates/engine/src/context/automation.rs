//! A local estimate can justify token fitting. Only a provider error can
//! justify a turn-limit retry. Never mix the two or use transcript length.
#[cfg(test)]
use super::policy;
use super::stability::Watch;
use crate::usage::Usage;
use std::time::{Duration, Instant};

#[derive(Default)]
pub(crate) struct State {
    route: Option<([u8; 32], usize)>,
    watch: Watch,
    last_prompt: usize,
    cached_at: Option<Instant>,
}
impl State {
    pub(crate) fn bind(&mut self, route: [u8; 32], budget: usize) {
        if self.route != Some((route, budget)) {
            self.watch.reset();
            self.cached_at = None;
            self.last_prompt = 0;
            self.route = Some((route, budget));
        }
    }
    pub(crate) fn warm(&self) -> bool {
        self.cached_at
            .is_some_and(|at| at.elapsed() < Duration::from_secs(300))
    }
    pub(crate) fn observe(&mut self, usage: Option<Usage>, trigger: usize) {
        self.last_prompt = usage.map_or(0, |u| usize::try_from(u.prompt()).unwrap_or(usize::MAX));
        self.cached_at = usage.filter(|u| u.cache_read != 0).map(|_| Instant::now());
        self.watch.note_request(self.last_prompt, trigger);
    }
    /// Only a measured prompt can raise the pressure above the local estimate.
    pub(crate) fn pressure(&self, estimate: usize) -> usize {
        estimate.max(self.last_prompt)
    }

    pub(crate) fn paused(&self) -> bool {
        self.watch.paused()
    }

    pub(crate) fn take_warning(&mut self) -> bool {
        self.watch.take_warning()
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
