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
                    || row["tool_calls"]
                        .as_array()
                        .is_some_and(|calls| !calls.is_empty()))
        })
        .count()
}

/// `earlier` includes the current turn plus the streaming placeholder;
/// the rejected request does not. The summary acknowledgement is generated
/// solely for role alternation. It must not replace a real Responses turn.
pub(crate) fn refit(
    earlier: &mut Vec<Value>,
    messages: &[Value],
    entries: usize,
    server: bool,
    redact: bool,
) -> Result<Vec<Value>> {
    let prefix = earlier
        .len()
        .checked_sub(entries.saturating_add(1))
        .context("Missing history prefix")?;
    let current = messages
        .len()
        .checked_sub(entries)
        .context("Missing current turn")?;
    ensure!(prefix > 0 && current > 0, "Missing system instructions");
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
