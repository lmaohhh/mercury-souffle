//! Small fail-closed ownership and normalized-result checks for the CUA adapter.
use super::{
    CuaAuthority, CuaDiagnostic, CuaResult, CuaState, CuaTarget, ElementBinding,
    invalidate_capture_state,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// A pending read owns the old binding. Only a successful pure listing may restore it.
/// Dropping this owner cannot publish a target, even if a late driver reply exists.
pub(super) struct CaptureReservation {
    target: Option<CuaTarget>,
    authority: Option<CuaAuthority>,
    serial: u64,
    tokens: BTreeMap<String, ElementBinding>,
}

impl CaptureReservation {
    pub(super) fn take(state: &mut CuaState) -> Self {
        let saved = Self {
            target: state.target.take(),
            authority: state.capture_authority.take(),
            serial: state.capture_serial,
            tokens: std::mem::take(&mut state.tokens),
        };
        invalidate_capture_state(state);
        saved
    }

    pub(super) fn restore_after_list(self, state: &mut CuaState) {
        if self.target.is_some()
            && self.authority.as_ref().is_some_and(|authority| {
                authority.connection_generation == state.connection_generation
            })
        {
            state.target = self.target;
            state.capture_authority = self.authority;
            state.capture_serial = self.serial;
            state.tokens = self.tokens;
        }
    }
}

fn optional_field(object: &Value, name: &str, valid: impl FnOnce(&Value) -> bool) -> bool {
    object.get(name).is_none_or(valid)
}

fn nullable_bool(value: &Value) -> bool {
    value.is_null() || value.is_boolean()
}

fn content_array(value: &Value) -> bool {
    value.as_array().is_some_and(|items| items.iter().all(Value::is_object))
}

/// A minimal object ack is legitimate. A scalar, typed-as-string flag or malformed
/// structured payload is not evidence of an applied effect. Unknown fields stay raw.
pub(super) fn normalized_object(value: &Value) -> bool {
    value.is_object()
        && optional_field(value, "isError", Value::is_boolean)
        && optional_field(value, "structuredContent", Value::is_object)
        && optional_field(value, "content", content_array)
}

pub(super) fn acknowledgement_valid(value: &Value) -> bool {
    let structured = &value["structuredContent"];
    normalized_object(value)
        && optional_field(value, "verified", nullable_bool)
        && optional_field(structured, "verified", nullable_bool)
        && optional_field(structured, "effect", Value::is_string)
        && optional_field(structured, "status", Value::is_string)
        && optional_field(structured, "refusal", |field| field.is_null() || field.is_object())
}

/// Prefer structured rows when present; an explicitly malformed structured field
/// cannot be hidden behind a top-level fallback. Missing is different from [].
pub(super) fn capture_elements(value: &Value) -> CuaResult<&[Value]> {
    let elements = value.get("structuredContent")
        .and_then(|structured| structured.get("elements"))
        .or_else(|| value.get("elements"));
    elements.and_then(Value::as_array).map(Vec::as_slice).ok_or_else(|| {
        CuaDiagnostic::new("driver_schema_invalid",
            "The CUA capture has no valid structured elements array; capture fresh state")
    })
}

pub(super) fn cancelled_outcome() -> (bool, Value) {
    (false, json!({"status":"cancelled"}))
}
