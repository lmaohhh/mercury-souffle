//! Manual compression is a request to change the model's view, not the transcript.
//! A focus or explicit split needs a new summary; only the ordinary request can
//! use a prepared handoff or a subscription checkpoint.
use super::{compact_exact, compress_history_with_plugin, conversation_size, open_chat_route};
use crate::{
    Config, History, Turn, models::GenerationOptions, privacy, prompt_cache::OptimizationPlugin,
    settings::ProfileSettings,
};
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::path::Path;

const DEFAULT_KEEP: usize = 2;
const MAX_KEEP: usize = 100;

/// Parsed arguments common to `/compress` and `/compact`.
#[derive(Default)]
pub struct ManualCompression {
    preview: bool,
    keep_last: Option<usize>,
    focus: Option<String>,
}

impl ManualCompression {
    /// Parse flags anywhere in the raw argument string, before interpreting the
    /// positional boundary. Ordinary focus text retains its spelling and case.
    pub fn parse(raw: &str) -> Result<Self> {
        let mut request = Self::default();
        let mut words = Vec::new();
        for word in raw.split_whitespace() {
            match word.to_ascii_lowercase().as_str() {
                "--preview" | "--dry-run" | "--dryrun" => request.preview = true,
                "--aggressive" => anyhow::bail!(
                    "--aggressive is not supported; use /compress here [N] to keep recent exchanges"
                ),
                _ => words.push(word),
            }
        }
        request.keep_last = keep_count(&words);
        if request.keep_last.is_none() && !words.is_empty() {
            request.focus = Some(words.join(" "));
        }
        Ok(request)
    }

    /// Structured callers may also request a boundary or preview. In particular,
    /// a false or absent field must never undo a preview flag in the raw text.
    pub fn with_options(
        mut self, preview: bool, partial: bool, keep_last: Option<u64>,
    ) -> Result<Self> {
        self.preview |= preview;
        if let Some(n) = keep_last {
            let n = n.clamp(1, MAX_KEEP as u64) as usize;
            ensure!(self.keep_last.is_none_or(|keep| keep == n), "Conflicting keep counts");
            self.keep_last = Some(n);
        } else if partial {
            self.keep_last.get_or_insert(DEFAULT_KEEP);
        }
        Ok(self)
    }

    /// Whether the existing plain compression policy applies, including sealing.
    pub fn is_plain(&self) -> bool {
        !self.preview && self.keep_last.is_none() && self.focus.is_none()
    }

    pub fn is_preview(&self) -> bool {
        self.preview
    }

    // A Mercury turn starts with a prompt and owns all of its tool rounds. An
    // exclusive turn index keeps those rounds and their evidence together.
    fn through(&self, history: &History) -> usize {
        let start = covered(history);
        let settled = history.settled_turns().unwrap_or(start);
        self.keep_last
            .map(|keep| history.turns.len().saturating_sub(keep))
            .filter(|&end| end > start)
            .map_or(settled, |end| end.min(settled))
    }

    /// Report the input split without resolving a provider, touching prepared
    /// work or opening attachments. A full request is still subject to the
    /// route's own tail and checkpoint policy when it actually runs.
    pub fn preview(&self, history: &History) -> Option<Value> {
        if !self.preview {
            return None;
        }
        let start = covered(history);
        let through = self.through(history);
        let head = rows(&history.turns[start..through]);
        let tail = rows(&history.turns[through..]);
        let total = head + tail;
        let tokens = conversation_size(history, &[]);
        let mut lines = vec![
            "Preview — no changes made.".to_owned(),
            format!("Would compress {head} of {total} message(s) (~{tokens} tokens currently in context)."),
        ];
        let partial = self.keep_last.is_some_and(|keep| keep < history.turns.len() - start);
        if partial {
            let kept = history.turns.len() - through;
            lines.push(format!("Boundary: keeping the last {kept} exchange(s) ({tail} message(s)) verbatim."));
        } else if self.keep_last.is_some() {
            lines.push("Boundary: 'here' would keep everything — falling back to full compression.".into());
        }
        if let Some(mut topic) = self.focus.clone() {
            privacy::redact(&mut topic);
            lines.push(format!("Focus topic: \"{topic}\""));
        }
        lines.push("Run the command again without the preview flag to apply.".into());
        Some(json!({
            "lines": lines, "head_count": head, "tail_count": tail, "message_count": total,
            "partial": partial, "approx_tokens": tokens,
        }))
    }
}

fn covered(history: &History) -> usize {
    history.active_summary().map_or(0, |summary| summary.through)
}

fn rows(turns: &[Turn]) -> usize {
    turns.iter().map(|turn| 1 + turn.entries.len()).sum()
}

fn keep_count(words: &[&str]) -> Option<usize> {
    let words = match words {
        [up, to, here, ..] if up.eq_ignore_ascii_case("up") && to.eq_ignore_ascii_case("to")
            && here.eq_ignore_ascii_case("here") => &words[2..],
        _ => words,
    };
    let first = words.first()?.to_ascii_lowercase();
    let value = match first.as_str() {
        "here" => words.get(1).copied().unwrap_or_default(),
        "--keep" | "-k" => *words.get(1)?,
        other => other.strip_prefix("--keep=")?,
    };
    Some(match value.parse::<i64>() {
        Ok(n) => n.clamp(1, MAX_KEEP as i64) as usize,
        Err(e) => match e.kind() {
            std::num::IntErrorKind::PosOverflow => MAX_KEEP,
            std::num::IntErrorKind::NegOverflow => 1,
            _ => DEFAULT_KEEP,
        },
    })
}

/// Summarize into the caller's draft. The owner retains the session lock and
/// commits the draft only after rechecking the route and conversation fences.
pub async fn compress_manual(
    history: &mut History,
    config: Config,
    profile: &Path,
    session: &Path,
    options: GenerationOptions,
    plugin: Option<OptimizationPlugin>,
    request: &ManualCompression,
) -> Result<bool> {
    if request.is_preview() {
        return Ok(false);
    }
    if request.is_plain() {
        return compress_history_with_plugin(history, config, profile, session, options, plugin).await;
    }
    let through = request.through(history);
    if through <= covered(history) {
        return Ok(false);
    }
    let settings = ProfileSettings::load(profile)?;
    let provider = open_chat_route(config, profile, session, options).await?;
    compact_exact(
        history, through, &provider, settings.redact_secrets, session, request.focus.as_deref(),
    ).await
}

#[cfg(test)]
mod tests;
