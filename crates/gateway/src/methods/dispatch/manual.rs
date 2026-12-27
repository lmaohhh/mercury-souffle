//! State comparisons and replies for manual compression. No session handles,
//! provider calls or writes: dispatch captures these values under its fences.
use serde_json::{Value, json};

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
    plain: bool,
    rows: impl ExactSizeIterator<Item = usize>,
    prior: usize,
    through: usize,
    sealed: bool,
    changed: bool,
) -> Value {
    // Preserve the original turn-based plain RPC. Explicit requests use the
    // same prompt and entry counts as preview, excluding already covered turns.
    let (before, after) = if plain {
        (rows.len(), rows.len() - through)
    } else {
        let mut before = 0usize;
        let mut after = 0usize;
        for (index, count) in rows.enumerate() {
            if index >= prior {
                before += count;
            }
            if index >= through {
                after += count;
            }
        }
        (before, after)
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
