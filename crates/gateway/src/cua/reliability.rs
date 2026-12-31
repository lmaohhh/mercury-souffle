//! Stateless validation and redaction of normalized driver results.
use serde_json::{Value, json};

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
pub(super) fn capture_elements(value: &Value) -> Option<&[Value]> {
    let elements = value.get("structuredContent")
        .and_then(|structured| structured.get("elements"))
        .or_else(|| value.get("elements"));
    elements.and_then(Value::as_array).map(Vec::as_slice)
}

pub(super) fn parse_driver_token(token: &str) -> Option<usize> {
    let (handle, index) = token.split_once(':')?;
    let hex = handle.strip_prefix('s')?;
    if hex.len() != 8
        || !hex
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return None;
    }
    if index.is_empty() || !index.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    index.parse().ok()
}

pub(super) fn sanitize_driver_value(value: &mut Value) {
    match value {
        Value::Object(object) => {
            object.remove("element_token");
            for value in object.values_mut() {
                sanitize_driver_value(value);
            }
        }
        Value::Array(values) => {
            for value in values {
                sanitize_driver_value(value);
            }
        }
        _ => {}
    }
}

pub(super) fn cancelled_outcome() -> (bool, Value) {
    (false, json!({"status":"cancelled"}))
}
