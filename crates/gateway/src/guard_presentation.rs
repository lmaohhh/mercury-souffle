//! Viewer-only guard metadata. Durable history remains owned by the engine writer.
use mercury_engine::Turn;
use serde_json::{Value, json};

pub(super) fn terminal(payload: &mut Value, turn: Option<&Turn>, restricted: bool) {
    if restricted { return; }
    let Some(turn) = turn else { return; };
    let Value::Object(fields) = serde_json::to_value(&turn.guards)
        .expect("typed guard receipts serialize") else { return; };
    if let Some(target) = payload.as_object_mut() { target.extend(fields); }
    if turn.guards.guard_output.is_some() {
        payload["code"] = json!("output_repetition");
        payload["retryable"] = json!(false);
    }
}

pub(super) fn row(message: &mut Value, turn: &Turn, ordinal: usize) {
    let Some(index) = ordinal.checked_sub(1) else { return; };
    let receipts: Vec<_> = turn.guards.guard_receipts.iter()
        .filter(|receipt| receipt.entry_index == index).collect();
    if !receipts.is_empty() { message["guard_receipts"] = json!(receipts); }
    if let Some(output) = &turn.guards.guard_output
        && output.entry_index == index
    { message["guard_output"] = json!(output); }
}
