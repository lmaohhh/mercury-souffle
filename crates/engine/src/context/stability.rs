//! Session-local brakes on elective summaries. Neither a reading nor a call count
//! requests work. Manual compression and provider rejection recovery bypass the brakes.

use crate::settings::CompressionSettings;
use std::time::{Duration, Instant};

const RAPID_CALLS: u8 = 3;
const REFILL_STRIKES: u8 = 3;
const RECOVERY_WINDOW: Duration = Duration::from_secs(300);

/// The idle clock is independent of token pressure and preparation mode. The caller
/// owns the activity timestamp, once-per-gap claim, growth floor and automatic gates.
pub(crate) fn idle_due(settings: &CompressionSettings, elapsed: Duration) -> bool {
    let seconds = settings.idle_compact_after_seconds;
    settings.enabled && seconds != 0 && elapsed >= Duration::from_secs(seconds)
}

#[derive(Clone, Debug, Default)]
enum Reading {
    #[default]
    Inactive,
    FirstAfterCompaction,
    Marginal { last: usize, calls: u8 },
}

#[derive(Clone, Copy, Debug, Default)]
enum Convergence {
    #[default]
    Clear,
    OneMiss,
    BlockedSince(Instant),
}

impl Convergence {
    fn paused_at(self, now: Instant) -> bool {
        matches!(self, Self::BlockedSince(start) if now.duration_since(start) < RECOVERY_WINDOW)
    }

    fn miss(&mut self, now: Instant) {
        if matches!(self, Self::Clear) {
            *self = Self::OneMiss;
        } else if !self.paused_at(now) {
            // An expired block counts as one miss: a failed probe blocks again.
            *self = Self::BlockedSince(now);
        }
    }
}

/// Keep one watch per session and reset it when the model or its budget changes.
#[derive(Clone, Debug, Default)]
pub(crate) struct Watch {
    reading: Reading,
    convergence: Convergence,
    rapid_refills: u8,
    warned: bool,
}

impl Watch {
    /// Arm one verdict only after a committed compaction, never after preparation.
    pub(crate) fn note_compaction(&mut self) {
        self.reading = Reading::FirstAfterCompaction;
    }

    /// Report the provider's full prompt usage once per response. Do not mix in
    /// rough preflight estimates, which can hide a prompt that never actually fits.
    pub(crate) fn note_request(&mut self, prompt_tokens: usize, threshold: usize) {
        self.request_at(prompt_tokens, threshold, Instant::now());
    }

    fn request_at(&mut self, tokens: usize, threshold: usize, now: Instant) {
        if tokens == 0 || threshold == 0 {
            // Missing usage cannot prove a clearance or charge a later request for it.
            if matches!(self.reading, Reading::FirstAfterCompaction) {
                self.reading = Reading::Inactive;
            }
            return;
        }
        if !self.paused_at(now) {
            self.warned = false;
        }
        if tokens < threshold {
            self.convergence = Convergence::Clear;
        }
        match std::mem::take(&mut self.reading) {
            Reading::Inactive => {}
            Reading::FirstAfterCompaction => self.clearance(tokens, threshold, now),
            Reading::Marginal { last, calls } => self.refill(tokens, threshold, last, calls),
        }
    }

    fn clearance(&mut self, tokens: usize, threshold: usize, now: Instant) {
        if tokens >= threshold {
            self.convergence.miss(now);
            if self.rapid_refills < REFILL_STRIKES {
                self.rapid_refills = 0;
            }
        } else if threshold - tokens >= threshold.div_ceil(10) {
            // At least 10% headroom after a compaction clears even a latched pause.
            self.rapid_refills = 0;
        } else if self.rapid_refills < REFILL_STRIKES {
            self.reading = Reading::Marginal {
                last: tokens,
                calls: 0,
            };
        }
    }

    fn refill(&mut self, tokens: usize, threshold: usize, last: usize, calls: u8) {
        if tokens.saturating_sub(last) >= threshold.div_ceil(4) {
            // A single step of at least 25% is new input. Retire this observation
            // without either adding a strike or losing the previous streak.
            return;
        }
        let calls = calls.saturating_add(1);
        if tokens < threshold {
            self.reading = Reading::Marginal { last: tokens, calls };
        } else if calls <= RAPID_CALLS {
            self.rapid_refills += 1;
        } else {
            self.rapid_refills = 0;
        }
    }

    fn paused_at(&self, now: Instant) -> bool {
        self.rapid_refills >= REFILL_STRIKES || self.convergence.paused_at(now)
    }

    /// Gate elective work, including preparation, but never forced recovery.
    pub(crate) fn paused(&self) -> bool {
        self.paused_at(Instant::now())
    }

    pub(crate) fn take_warning(&mut self) -> bool {
        if self.warned || !self.paused() {
            return false;
        }
        self.warned = true;
        true
    }

    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests;
