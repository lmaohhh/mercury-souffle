//! Preserve the in-flight request as assembled, not a second copy from
//! disk: recall and side-effect receipts live in its turn-local suffix.
use super::*;
use anyhow::Context;
#[cfg(test)]
mod tests;

fn assistant_rows(messages: &[Value]) -> usize {
    messages
        .iter()
        .filter(|row| {
            row["role"] == "assistant"
                && (row["content"]
                    .as_str()
                    .is_some_and(|s| !s.trim().is_empty())
                    || row["content"].as_array().is_some_and(|parts| {
                        parts.iter().any(|part| {
                            part["type"] == "text"
                                && part["text"]
                                    .as_str()
                                    .is_some_and(|s| !s.trim().is_empty())
                        })
                    })
                    || row["tool_calls"]
                        .as_array()
                        .is_some_and(|calls| !calls.is_empty()))
        })
        .count()
}

/// The projected turn has a prompt and one row per entry. Only a streaming
/// turn has an extra blank assistant row absent from the outbound request.
/// The summary acknowledgement must not replace a real Responses turn.
pub(crate) fn refit(
    earlier: &mut Vec<Value>,
    messages: &[Value],
    entries: usize,
    server: bool,
    redact: bool,
) -> Result<Vec<Value>> {
    let projected = entries.saturating_add(1);
    let prefix = earlier
        .len()
        .checked_sub(projected)
        .context("Missing history prefix")?;
    let placeholder = earlier.last().is_some_and(|row| {
        row["role"] == "assistant"
            && row.get("tool_calls").is_none()
            && (row["content"].is_null() || row["content"] == "")
    });
    let current = messages
        .len()
        .checked_sub(projected - usize::from(placeholder))
        .context("Missing current turn")?;
    ensure!(prefix > 0 && current > 0, "Missing system instructions");
    ensure!(
        messages
            .get(current)
            .is_some_and(|row| row["role"] == "user"),
        "Missing current prompt"
    );
    earlier.truncate(prefix);
    if server {
        ensure!(
            prefix >= 3 && earlier[1]["role"] == "user" && earlier[2]["role"] == "assistant",
            "Missing summary pair"
        );
        earlier.remove(2);
    }
    earlier[0] = messages[0].clone();
    if redact {
        privacy::redact_messages(earlier);
    }
    earlier.extend_from_slice(&messages[current..]);
    if server {
        ensure!(
            assistant_rows(earlier) < assistant_rows(messages),
            "No assistant turn removed by recovery"
        );
    }
    Ok(std::mem::take(earlier))
}
