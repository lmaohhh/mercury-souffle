//! A typed provider rejection, never a row count, enters this path.
//! Validate the result on a private projection. Dropping the future preserves
//! live history even after a prepared summary has been read.
use super::*;

fn has_reply(turns: &[Turn]) -> bool {
    turns.iter().flat_map(|turn| &turn.entries).any(|entry| {
        matches!(entry,
        Entry::Assistant{text,calls,..} if !text.trim().is_empty() || !calls.is_empty())
    })
}
fn shrank(original: &History, candidate: &History, running: usize) -> bool {
    let start = original.active_summary().map_or(0, |s| s.through);
    let Some(summary) = candidate.active_summary() else {
        return false;
    };
    summary.through > start
        && summary.through <= running
        && !summary.text.trim().is_empty()
        && candidate.turns == original.turns
        && has_reply(&original.turns[start..summary.through])
        && conversation_size(candidate, &[]) < conversation_size(original, &[])
}

pub(crate) async fn compress_for_turn_limit(
    history: &mut History,
    running: usize,
    provider: &Provider,
    budget: usize,
    redact: bool,
    session: &Path,
    dispatch_budget: &mut SummaryDispatchBudget,
) -> Result<bool> {
    if running.checked_add(1) != Some(history.turns.len()) || !policy::enabled(session) {
        return Ok(false);
    }
    let start = history.active_summary().map_or(0, |s| s.through);
    let mut candidate = history.clone();
    if prepared::consume(
        &mut candidate,
        running,
        provider,
        budget,
        redact,
        session,
        dispatch_budget.plugin,
    )
    .await
        && shrank(history, &candidate, running)
    {
        history.summary = candidate.summary;
        return Ok(true);
    }
    let through = policy::recovery_boundary(history, running, budget);
    if !policy::settled(history, start, through) || !has_reply(&history.turns[start..through]) {
        return Ok(false);
    }
    candidate.summary.clone_from(&history.summary);
    let mut summarizer = Summarizer {
        provider,
        redact,
        timeout: SUMMARY_TIMEOUT,
        dispatch_budget,
        use_fallback: false,
    };
    if !summarizer
        .fold(&mut candidate, through, budget, session)
        .await?
        || !shrank(history, &candidate, running)
    {
        return Ok(false);
    }
    history.summary = candidate.summary;
    Ok(true)
}
