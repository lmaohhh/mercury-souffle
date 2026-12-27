//! Use token pressure, not a proxy for the server's model-turn counter.
//! `budget` is Mercury's 75% hard fit allowance. Keep it intact for checkpoint
//! replay, tools and overflow, and derive the earlier elective trigger separately.
use super::{fold_through, turn_tokens};
use crate::history::History;

#[cfg(test)]
mod tests;

/// Never convert an outstanding tool effect into a receipt. Input comes
/// only from stored turns, not the provider's interrupted-batch repairs.
pub(super) fn settled(history: &History, start: usize, through: usize) -> bool {
    start < through
        && history
            .turns
            .get(start..through)
            .is_some_and(|range| range.iter().all(completed_batches))
}
fn completed_batches(turn: &crate::history::Turn) -> bool {
    use crate::history::{Entry, Status};
    if turn.status == Status::Running {
        return false;
    }
    let mut pending = std::collections::HashMap::new();
    for entry in &turn.entries {
        match entry {
            Entry::Tool { id, name, .. } => {
                if pending.remove(id.as_str()) != Some(name.as_str()) {
                    return false;
                }
            }
            _ if !pending.is_empty() => return false,
            Entry::Assistant { calls, .. } => {
                for call in calls {
                    if call.id.is_empty()
                        || pending
                            .insert(call.id.as_str(), call.name.as_str())
                            .is_some()
                    {
                        return false;
                    }
                }
            }
            _ => {}
        }
    }
    pending.is_empty()
}

pub(super) fn enabled(session: &std::path::Path) -> bool {
    let (root, id) = crate::db::place(session);
    !id.starts_with("sessions/")
        || crate::settings::ProfileSettings::load(&root).is_ok_and(|s| s.compression.enabled)
}
pub(super) fn retention(session: &std::path::Path, budget: usize) -> usize {
    let (root, id) = crate::db::place(session);
    let lean = !id.starts_with("sessions/")
        || crate::settings::ProfileSettings::load(&root).is_ok_and(|s| s.compression.lean_tail);
    tail(budget, lean)
}

pub(crate) fn threshold(budget: usize) -> usize {
    if budget == usize::MAX || budget == 0 {
        return budget;
    }
    // Keep the existing small-window floor. Never make a 10k tail larger
    // than the window that will have to hold the handoff and that tail.
    if budget <= 48_000 {
        return budget;
    }
    ((budget as u128 * 35 / 75) as usize).max(1)
}

pub(super) fn preparable(prompt: u64, budget: usize) -> bool {
    let trigger = threshold(budget);
    let percent = if budget <= 48_000 { 80 } else { 88 };
    prompt != 0
        && trigger != 0
        && trigger != usize::MAX
        && u128::from(prompt) >= (trigger as u128 * percent / 100)
}

pub(super) fn tail(budget: usize, lean: bool) -> usize {
    let legacy = (budget as f64 * super::KEEP) as usize;
    if !lean {
        return legacy;
    }
    (budget / 30).clamp(10_000, 25_000).min(legacy)
}

/// Called only AFTER an explicit turn-limit response. A tiny transcript
/// can be over the server limit. Keep roughly a quarter of the older input
/// by size, even if all its text fits in the normal retention allowance.
pub(super) fn recovery_boundary(history: &History, running: usize, budget: usize) -> usize {
    let start = history.active_summary().map_or(0, |s| s.through);
    if running <= start || running > history.turns.len() {
        return start;
    }
    let input = history.turns[start..running]
        .iter()
        .map(turn_tokens)
        .fold(0usize, usize::saturating_add);
    let keep = tail(budget, true).min(input / 4);
    fold_through(history, running, keep).clamp(start + 1, running)
}
