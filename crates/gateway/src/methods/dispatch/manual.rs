//! Manual compression on the existing attached-session RPC. This module does
//! not grant access or construct a new chat, provider or background task.
use super::*;
use mercury_engine::ManualCompression;
use tokio::time::{Duration, Instant};

// Leave the desktop's 30-second RPC margin intact, including the wait to commit.
const MANUAL_TIMEOUT: Duration = Duration::from_secs(2_270);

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
    for key in ["focus_topic", "focus", "args"] {
        if let Some(text) = optional_string(params, key)?
            && raw.replace(text).is_some()
        {
            return Err(RpcError::invalid("Supply one compression argument string"));
        }
    }
    let keep = match params.get("keep_last") {
        None => None,
        Some(n) => Some(n.as_u64().ok_or_else(|| RpcError::invalid("keep_last must be a nonnegative integer"))?),
    };
    let args = if flag(params, "aggressive")? { "--aggressive" } else { raw.unwrap_or_default() };
    ManualCompression::parse(args)
        .map_err(|e| RpcError::new(-32602, "unsupported_compress_options", e.to_string()))?
        .with_options(flag(params, "preview")?, flag(params, "partial")?, keep)
        .map_err(|e| RpcError::invalid(e.to_string()))
}

pub(super) fn preview(mut report: Value) -> Value {
    let output = report["lines"].as_array().into_iter().flatten()
        .filter_map(Value::as_str).collect::<Vec<_>>().join("\n");
    report["status"] = json!("preview");
    report["compressed"] = json!(false);
    report["checkpoint"] = json!(false);
    report["removed"] = json!(0);
    report["before_messages"] = report["message_count"].clone();
    report["after_messages"] = report["message_count"].clone();
    report["output"] = json!(output);
    report
}
