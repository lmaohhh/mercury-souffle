//! Manual compression on the existing attached-session RPC. This module does
//! not grant access or construct a new chat, provider or background task.
use super::*;
use mercury_engine::ManualCompression;
use tokio::time::{Duration, Instant};

// Leave the desktop's 30-second RPC margin intact, including the wait to commit.
const MANUAL_TIMEOUT: Duration = Duration::from_secs(2_270);
const RAW_ARGS: [&str; 3] = ["focus_topic", "focus", "args"];

pub(super) struct Draft {
    revision: u64,
    generation: u64,
    route: crate::SessionRoute,
    config: Config,
    before: usize,
    pub(super) history: History,
    pub(super) prior: usize,
    selected: (Option<String>, mercury_engine::models::NativeRoute),
}

pub(super) async fn attached_session(
    owner: &Arc<Shared>,
    params: &Value,
    peer: &Peer,
) -> Result<Arc<LiveSession>, RpcError> {
    if peer.canonical {
        owner.attached(params, peer).await
    } else {
        owner.command_chat(params, peer).await
    }
}

pub(super) fn draft(session: &LiveSession, engine: &Session) -> Result<Draft, RpcError> {
    let (revision, generation, route) = {
        let view = lock(&session.view);
        view.authority.route.require_unhosted_maintenance()?;
        require_idle_context(&view)?;
        (view.revision, view.generation, view.authority.route.clone())
    };
    let history = engine.history().clone();
    let prior = history
        .active_summary()
        .map_or(0, |summary| summary.through);
    Ok(Draft {
        revision,
        generation,
        route,
        config: lock(&session.config).clone(),
        before: history.turns.len(),
        history,
        prior,
        selected: current_route(session),
    })
}

fn current_route(session: &LiveSession) -> (Option<String>, mercury_engine::models::NativeRoute) {
    let settings = lock(&session.settings);
    (
        settings.generation_options.provider_group.clone(),
        settings.generation_options.native_route(),
    )
}

fn options(
    engine: &Session,
    selected: &(Option<String>, mercury_engine::models::NativeRoute),
) -> mercury_engine::models::GenerationOptions {
    let mut options = mercury_engine::models::GenerationOptions::default();
    options.provider_group.clone_from(&selected.0);
    options.fill_native_route(&selected.1);
    options.session_id = engine.opencode_session_id();
    options
}

pub(super) async fn summarize(
    owner: &Shared,
    session: &LiveSession,
    engine: &mut Session,
    draft: &mut Draft,
    request: &ManualCompression,
) -> Result<(bool, bool), RpcError> {
    let options = options(engine, &draft.selected);
    let mut history = draft.history.clone();
    let sealed = request.is_plain()
        && engine
            .seal_history(&mut history, draft.config.clone(), options.clone())
            .await
            .unwrap_or(false);
    let changed = sealed
        || mercury_engine::compress_manual(
            &mut history,
            draft.config.clone(),
            owner.library.root(),
            &session.dir,
            options,
            owner.optimization_plugin,
            request,
        )
        .await
        .map_err(RpcError::internal)?;
    draft.history = history;
    Ok((sealed, changed))
}

pub(super) async fn publish(
    owner: &Shared,
    peer: &Peer,
    session: &Arc<LiveSession>,
    engine: &mut Session,
    draft: &Draft,
    changed: bool,
    deadline: Instant,
) -> Result<(), RpcError> {
    if !changed {
        return Ok(());
    }
    let _catalog_order = owner.catalog_edits.lock().await;
    let _admissions = lock(&owner.admissions);
    let refresh_prompt = peer.local_native && !lock(&session.summary).archived;
    let same_config =
        *lock(&session.config) == draft.config && current_route(session) == draft.selected;
    let mut view = lock(&session.view);
    view.authority.route.require_unhosted_maintenance()?;
    let waiting = archived_tools::waiting_for_engine(&view, draft.generation, draft.before);
    if outdated(
        same_config,
        view.authority.route != draft.route,
        &view.history != engine.history(),
        view.revision != draft.revision,
        view.generation != draft.generation,
        waiting,
    ) {
        return Err(RpcError::fenced(
            "session_busy",
            "The conversation changed while it was being summarized",
            &view,
        ));
    }
    require_live(owner, peer, deadline)?;
    if refresh_prompt {
        let authority = serde_json::to_value(&view.authority).map_err(RpcError::internal)?;
        session
            .writer
            .commit_refreshing_prompt(Some(&draft.history), &authority)
            .map_err(RpcError::internal)?;
    } else {
        view.authority
            .persist(&session.writer, Some(&draft.history))
            .map_err(RpcError::internal)?;
    }
    engine.accept_committed_history(draft.history.clone());
    view.history = draft.history.clone();
    view.revision += 1;
    Ok(())
}

pub(super) async fn keep_alive(owner: &Arc<Shared>, params: &Value, peer: &Peer) -> RpcResult {
    // A cache refresh can be billable. Never let it swallow a manual dry run.
    if RAW_ARGS
        .into_iter()
        .chain(["preview", "partial", "keep_last", "aggressive"])
        .any(|key| params.get(key).is_some())
    {
        return Err(RpcError::invalid(
            "Do not mix keep_alive and compression options",
        ));
    }
    owner.keep_cache_alive(params, peer).await
}

fn cancelled() -> RpcError {
    RpcError::new(4001, "cancelled", "Compression cancelled")
}

fn timed_out() -> RpcError {
    RpcError::new(4001, "compression_timeout", "Compression timed out")
}

pub(super) async fn dispatch(owner: &Arc<Shared>, params: &Value, peer: &Peer) -> RpcResult {
    let deadline = Instant::now() + MANUAL_TIMEOUT;
    // Drop the in-flight operation and its draft on disconnect, including while
    // waiting for a prepared summary. Never detach a writer from its request.
    tokio::select! {
        biased;
        _ = peer.stop.cancelled() => Err(cancelled()),
        _ = owner.shutdown.cancelled() => Err(cancelled()),
        _ = tokio::time::sleep_until(deadline) => Err(timed_out()),
        result = Box::pin(owner.compress_session(params, peer, deadline)) => result,
    }
}

// Cancellation can arrive during the last poll of the selected future.
pub(super) fn require_live(owner: &Shared, peer: &Peer, deadline: Instant) -> Result<(), RpcError> {
    if peer.stop.is_cancelled() || owner.shutdown.is_cancelled() {
        return Err(cancelled());
    }
    if Instant::now() >= deadline {
        return Err(timed_out());
    }
    Ok(())
}

pub(super) fn outdated(
    same_config: bool,
    route_changed: bool,
    transcript_changed: bool,
    revision_changed: bool,
    generation_changed: bool,
    waiting: bool,
) -> bool {
    !same_config
        || route_changed
        || transcript_changed
        || ((revision_changed || generation_changed) && !waiting)
}

fn flag(params: &Value, name: &str) -> Result<bool, RpcError> {
    match params.get(name) {
        Some(Value::Bool(value)) => Ok(*value),
        None => Ok(false),
        _ => Err(RpcError::invalid(format!("{name} must be a boolean"))),
    }
}

/// Stock session.compress calls the raw slash argument `focus_topic`; the
/// canonical mutation payload calls it `focus`. Both must honor dry-run flags.
pub(super) fn request(params: &Value) -> Result<ManualCompression, RpcError> {
    if !params["action"].is_null() {
        return Err(RpcError::invalid("Unknown compression action"));
    }
    let mut raw = None;
    for key in RAW_ARGS {
        if let Some(text) = optional_string(params, key)?
            && raw.replace(text).is_some()
        {
            return Err(RpcError::invalid("Supply one compression argument string"));
        }
    }
    let keep = match params.get("keep_last") {
        None => None,
        Some(n) => Some(
            n.as_u64()
                .ok_or_else(|| RpcError::invalid("keep_last must be a nonnegative integer"))?,
        ),
    };
    let args = if flag(params, "aggressive")? {
        "--aggressive"
    } else {
        raw.unwrap_or_default()
    };
    ManualCompression::parse(args)
        .map_err(|e| RpcError::new(-32602, "unsupported_compress_options", e.to_string()))?
        .with_options(flag(params, "preview")?, flag(params, "partial")?, keep)
        .map_err(|e| RpcError::invalid(e.to_string()))
}

pub(super) fn preview(mut report: Value) -> Value {
    let output = report["lines"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>()
        .join("\n");
    report["status"] = json!("preview");
    report["compressed"] = json!(false);
    report["checkpoint"] = json!(false);
    report["removed"] = json!(0);
    report["before_messages"] = report["message_count"].clone();
    report["after_messages"] = report["message_count"].clone();
    report["output"] = json!(output);
    report
}

pub(super) fn receipt(
    request: &ManualCompression,
    history: &History,
    prior: usize,
    sealed: bool,
    changed: bool,
) -> Value {
    let through = history
        .active_summary()
        .map_or(0, |summary| summary.through);
    // Preserve the original turn-based plain RPC. Explicit requests report the
    // same prompt and entry rows as preview, excluding already covered turns.
    let (before, after) = if request.is_plain() {
        (history.turns.len(), history.turns.len() - through)
    } else {
        let count = |start: usize| {
            history.turns[start..]
                .iter()
                .map(|turn| 1 + turn.entries.len())
                .sum::<usize>()
        };
        (count(prior), count(through))
    };
    let headline = match (sealed, changed) {
        (true, _) => "Saved a subscription checkpoint".into(),
        (false, true) => format!(
            "Summarized {} earlier messages",
            before.saturating_sub(after)
        ),
        (false, false) => "Nothing to summarize".into(),
    };
    json!({
        "status": if changed { "compressed" } else { "noop" },
        "compressed":changed, "checkpoint":sealed, "removed":0,
        "before_messages":before, "after_messages":after,
        "summary":{"noop":!changed,"headline":headline},
    })
}
