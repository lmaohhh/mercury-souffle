//! Deterministic, payload-only Responses handoff stamps.
//! Adapted from the locally modified Hermes agent/codex_responses_adapter.py
//! (SHA-256 1e36bc547f36b354f7d883e0302b0d7487a96729b41be2e732b49dd383fd618e).
//! Retain licenses/Compaction-Donor-MIT with redistribution.
use serde_json::Value;

// The existing Mercury envelope, byte-for-byte. Share this constant with
// conversation_messages; do not replace Mercury's handoff with donor prose.
pub(super) const MERCURY_SUMMARY_PREFIX: &str = "[Summary of the earlier part of this conversation, written to fit the model's context. It is background, not a new request.]\n";

/// Call only on the actual, already checkpoint-selected Responses wire.
/// Caller messages/history/continuations must never be passed as this body.
pub(super) fn stamp(body: &mut Value) {
    let Some(item) = body
        .get_mut("input")
        .and_then(Value::as_array_mut)
        .and_then(|items| items.first_mut())
    else {
        return;
    };
    if item.get("role").and_then(Value::as_str) != Some("user") {
        return;
    }
    let Some(content) = item.get_mut("content") else {
        return;
    };
    let Some(text) = first_text(content) else {
        return;
    };
    let Some(split) = opening_boundary(text) else {
        return;
    };
    // Deliberately match donor idempotence: any immediate [ctx- prefix is
    // already stamped, including an incomplete or non-hex marker.
    if text[split..].starts_with("[ctx-") {
        return;
    }
    // Rust String is valid Unicode. For that shared domain these bytes equal
    // Python text.encode("utf-8", "replace"); no normalization or JSON hashing.
    let digest = ring::digest::digest(&ring::digest::SHA256, text.as_bytes());
    let suffix: String = digest.as_ref()[..4]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    *text = format!("{}[ctx-{suffix}] {}", &text[..split], &text[split..]);
}

fn first_text(content: &mut Value) -> Option<&mut String> {
    match content {
        Value::String(text) => Some(text),
        // Only the first array entry, irrespective of its type tag; never
        // search later parts, join parts, or touch adjacent media/metadata.
        Value::Array(parts) => match parts.first_mut()?.get_mut("text")? {
            Value::String(text) => Some(text),
            _ => None,
        },
        _ => None,
    }
}

fn opening_boundary(text: &str) -> Option<usize> {
    if text.starts_with(MERCURY_SUMMARY_PREFIX) {
        return Some(MERCURY_SUMMARY_PREFIX.len());
    }
    // Equivalent to donor ^(\[CONTEXT COMPACTION[^\]]*\]) on valid Unicode,
    // followed by exactly the required one ASCII space (extra spaces are rest).
    if !text.starts_with("[CONTEXT COMPACTION") {
        return None;
    }
    let close = text.find(']')?;
    text[close..].starts_with("] ").then_some(close + 2)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn body(content: Value) -> Value {
        json!({"input":[{"type":"message","role":"user","content":content}],
            "model":"fixture-model","instructions":"unchanged instructions",
            "prompt_cache_key":"unchanged-cache-scope"})
    }

    #[test]
    fn wire_parity_literal_sha256_and_unicode_vectors() {
        // Literal independent hashlib vectors, not production-computed oracles.
        for (original, expected) in [
            (
                "[CONTEXT COMPACTION] alpha",
                "[CONTEXT COMPACTION] [ctx-73a7dc48] alpha",
            ),
            (
                "[CONTEXT COMPACTION 2] alpha",
                "[CONTEXT COMPACTION 2] [ctx-212e4965] alpha",
            ),
            (
                "[CONTEXT COMPACTION] ",
                "[CONTEXT COMPACTION] [ctx-b86e24f3] ",
            ),
            (
                "[CONTEXT COMPACTION] café 🪐\r\n",
                "[CONTEXT COMPACTION] [ctx-cb53b11e] café 🪐\r\n",
            ),
            (
                "[CONTEXT COMPACTION] cafe\u{301} 🪐\r\n",
                "[CONTEXT COMPACTION] [ctx-2edd02f1] cafe\u{301} 🪐\r\n",
            ),
        ] {
            for content in [
                json!(original),
                json!([{"type":"input_text","text":original}]),
                json!([{"type":"vendor_text_tag","text":original}]),
            ] {
                let typed = content.is_array();
                let mut request = body(content);
                stamp(&mut request);
                let actual = if typed {
                    &request["input"][0]["content"][0]["text"]
                } else {
                    &request["input"][0]["content"]
                };
                assert_eq!(actual, &json!(expected));
            }
        }
        for (summary, suffix) in [("alpha", "013e2cec"), ("beta", "eb4597fa")] {
            let mut request = body(json!(format!("{MERCURY_SUMMARY_PREFIX}{summary}")));
            stamp(&mut request);
            assert_eq!(
                request["input"][0]["content"],
                json!(format!("{MERCURY_SUMMARY_PREFIX}[ctx-{suffix}] {summary}"))
            );
        }
    }

    #[test]
    fn wire_parity_changes_exactly_one_selected_text_slot() {
        let mut request = body(json!([
            {"type":"input_text","text":"[CONTEXT COMPACTION] alpha","metadata":{"keep":true}},
            {"type":"input_text","text":"second part is not hashed or changed"},
            {"type":"input_image","image_url":"data:fixture"}
        ]));
        request["input"].as_array_mut().unwrap().extend([
            json!({"type":"reasoning","id":"rs_fixture","encrypted_content":"opaque","summary":[]}),
            json!({"type":"function_call","call_id":"call_fixture","name":"terminal","arguments":"{}"}),
            json!({"type":"function_call_output","call_id":"call_fixture","output":"completed effect"}),
            json!({"type":"message","role":"user","content":"current request stays exact"}),
        ]);
        let original = request.clone();
        let mut expected = original.clone();
        expected["input"][0]["content"][0]["text"] =
            json!("[CONTEXT COMPACTION] [ctx-73a7dc48] alpha");
        stamp(&mut request);
        assert_eq!(request, expected);
        // A changed later part does not change the selected-text digest.
        let mut sibling = original;
        sibling["input"][0]["content"][1]["text"] = json!("different later part");
        stamp(&mut sibling);
        assert_eq!(
            sibling["input"][0]["content"][0]["text"],
            request["input"][0]["content"][0]["text"]
        );
    }

    #[test]
    fn wire_parity_idempotence_including_noncanonical_existing_markers() {
        for original in [
            "[CONTEXT COMPACTION] [ctx-deadbeef] alpha".to_owned(),
            "[CONTEXT COMPACTION] [ctx-not-hex".to_owned(),
            format!("{MERCURY_SUMMARY_PREFIX}[ctx-already] alpha"),
        ] {
            let mut request = body(json!(original));
            let expected = request.clone();
            stamp(&mut request);
            assert_eq!(request, expected);
        }
        let mut request = body(json!("[CONTEXT COMPACTION] alpha"));
        stamp(&mut request);
        let first = serde_json::to_vec(&request).unwrap();
        stamp(&mut request);
        assert_eq!(serde_json::to_vec(&request).unwrap(), first);
    }

    #[test]
    fn wire_parity_rejects_nonopening_or_unsupported_shapes_without_insertion() {
        let mut cases = vec![
            json!(null),
            json!({}),
            json!({"input":[]}),
            json!({"input":"not-array"}),
        ];
        for content in [
            json!(null),
            json!(17),
            json!([]),
            json!([null]),
            json!([{"text":null}]),
            json!([{"type":"input_image","image_url":"fixture"},{"text":"[CONTEXT COMPACTION] alpha"}]),
            json!(" [CONTEXT COMPACTION] alpha"),
            json!("[context compaction] alpha"),
            json!("[CONTEXT COMPACTION]\nalpha"),
            json!("[CONTEXT COMPACTION]\talpha"),
            json!("[CONTEXT COMPACTION]alpha"),
            json!("[CONTEXT COMPACTION alpha"),
            json!("ordinary active request"),
            json!("[Summary of something else]\nalpha"),
        ] {
            cases.push(body(content));
        }
        cases.push(json!({"input":[{"role":"assistant","content":"[CONTEXT COMPACTION] alpha"}]}));
        cases.push(
            json!({"input":[{"type":"compaction","encrypted_content":"fixture"},
            {"role":"user","content":"[CONTEXT COMPACTION] alpha"}]}),
        );
        cases.push(
            json!({"input":[{"role":"user","content":"ordinary first request"},
            {"role":"user","content":"[CONTEXT COMPACTION] alpha"}]}),
        );
        for mut request in cases {
            let expected = request.clone();
            stamp(&mut request);
            assert_eq!(request, expected);
        }
    }
}
