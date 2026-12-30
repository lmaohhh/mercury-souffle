//! Keep a conversation inside the model's context window.
//!
//! The transcript is never shortened. When a request would not fit, the older turns are summarized
//! once into [`Summary`], which stands in for them in later requests, so the cached prompt prefix
//! changes only when a summary is written. If the running turn alone is too large, its oldest tool
//! results are shortened in that request.
use crate::{
    history::{Entry, History, Status, Summary, Turn},
    inference::{self, ModelIdentity, ProviderRoute},
    models, privacy,
    provider::{Config, Provider},
    settings::ProfileSettings,
};
use anyhow::{Context as _, Result, ensure};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{LazyLock, Mutex},
    time::Duration,
    path::Path,
};

/// Used when neither the provider nor the model's name says otherwise.
const DEFAULT_WINDOW: usize = 128_000;
pub(crate) mod active;
pub(crate) mod automation;
pub(crate) mod policy;
mod rejection;
pub(crate) use rejection::compress_for_turn_limit;
pub(crate) mod prepared;
pub(crate) mod stability;
#[cfg(test)]
mod summary_spending;
mod handoff;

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
        mut self,
        preview: bool,
        partial: bool,
        keep_last: Option<u64>,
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
    options: models::GenerationOptions,
    plugin: Option<crate::prompt_cache::OptimizationPlugin>,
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

/// Leave room for the reply and for the estimate being approximate.
const FILL: f64 = 0.75;
/// How much of the window the turns kept in full may use after a summary.
const KEEP: f64 = 0.30;
pub(crate) const IMAGE_TOKENS: usize = 1_600;
const SUMMARY_TIMEOUT: Duration = Duration::from_secs(7_200);
const SUMMARY_DISPATCH_LIMIT: usize = 2;
const LOOKUP_TIMEOUT: Duration = Duration::from_secs(8);
/// Below this no known chat model is in danger, so its window is not looked up.
const LOOKUP_FLOOR: usize = 6_000;
const OMITTED: &str = "\n[The rest of this older tool result was left out to fit the model's context.]";

/// The most an attached clip can cost: twenty minutes at about ten tokens a second.
const MAX_CLIP_TOKENS: usize = crate::attachment::MAX_CLIP_SECONDS as usize * 10;

/// About four bytes per token; inline images cost a fixed amount rather than their base64 size,
/// and an audio clip costs by its playing time, bounded here from its size at the lowest bitrate.
fn tokens(value: &Value) -> usize {
    match value {
        Value::Object(fields) if fields.get("type").is_some_and(|v| v == "input_audio") => {
            let encoded = value.pointer("/input_audio/data").and_then(Value::as_str).map_or(0, str::len);
            (encoded / 4 * 3 / 100).clamp(1, MAX_CLIP_TOKENS)
        }
        Value::String(text) if text.starts_with("data:image/") => IMAGE_TOKENS,
        Value::String(text) => text.len().div_ceil(4),
        Value::Array(items) => items.iter().map(|item| tokens(item) + 1).sum(),
        Value::Object(fields) if fields.get("type").is_some_and(|v| v == "media") => {
            if value["mime"].as_str().is_some_and(|s| s.starts_with("image/")) { IMAGE_TOKENS }
            else { value["data"].as_str().map_or(0, |data| data.len().div_ceil(4)) }
        }
        Value::Object(fields) => fields.iter().map(|(key, item)| key.len().div_ceil(4) + tokens(item) + 1).sum(),
        _ => 1,
    }
}

pub(crate) fn estimate(messages: &[Value], tools: &[Value]) -> usize {
    messages.iter().chain(tools).map(tokens).sum()
}

/// The context window a model family is known to have, for endpoints that do not report one.
fn known_window(model: &str) -> usize {
    let model = model.to_ascii_lowercase();
    if model == "sol" {
        return 1_048_576;
    }
    [
        ("deepseek-reasoner", 1_000_000),
        ("deepseek-flash", 1_000_000),
        ("deepseek-souffle", 1_048_576),
        ("deepseek-sol", 1_048_576),
        // Keep the provider's broad family fallback after its specialized models.
        ("deepseek", 1_048_576),
        ("gemini", 1_000_000),
        ("gpt-4.1", 1_000_000),
        ("claude", 200_000),
        ("gpt-5", 272_000),
        ("codex", 272_000),
        ("grok", 256_000),
        ("gpt-4-32k", 32_000),
        ("gpt-3.5", 16_000),
    ]
    .into_iter()
    .find_map(|(name, window)| model.contains(name).then_some(window))
    .unwrap_or(DEFAULT_WINDOW)
}

type WindowKey = (String, String, Option<[u8; 32]>, Option<String>);
static WINDOWS: LazyLock<Mutex<HashMap<WindowKey, usize>>> = LazyLock::new(Default::default);

fn window_key(config: &Config) -> WindowKey {
    (config.base_url.clone(), config.model.clone(), models::cliproxyapi_scope(config), None)
}

fn route_window_key(provider: &Provider) -> WindowKey {
    let mut key = window_key(provider.config());
    if provider.config().kind == crate::provider::ProviderKind::CliProxyApi {
        key.2 = Some(provider.route_identity());
        key.3.clone_from(&provider.options().provider_group);
    }
    key
}

fn catalog_window(config: &Config) -> Option<usize> {
    models::cliproxyapi_context_length(config).and_then(|length| usize::try_from(length).ok())
        .filter(|length| *length >= 1_024)
}

/// The window the provider's own catalog reports for this model, looked up once per process.
async fn window(config: &Config) -> usize {
    let key = window_key(config);
    if let Some(window) = WINDOWS.lock().expect("context windows").get(&key) {
        return *window;
    }
    if config.kind == crate::provider::ProviderKind::CliProxyApi {
        return catalog_window(config).unwrap_or_else(|| known_window(&config.model));
    }
    let listed = match tokio::time::timeout(LOOKUP_TIMEOUT, models::discover(config.clone())).await {
        Ok(Ok(list)) => list.into_iter().find(|model| model.id == config.model).and_then(|model| model.context_length),
        _ => None,
    };
    if let Some(window) = listed.and_then(|n| usize::try_from(n).ok()).filter(|n| *n >= 1_024) {
        let mut windows = WINDOWS.lock().expect("context windows");
        *windows.entry(key).or_insert(window)
    } else {
        known_window(&config.model)
    }
}

/// The request size at which the conversation is compressed.
pub(crate) async fn budget(provider: &Provider, size: usize) -> usize {
    let window = match window_tokens(provider) {
        Some(window) => window,
        None if size < LOOKUP_FLOOR => return usize::MAX,
        None => window(provider.config()).await,
    };
    (window as f64 * FILL) as usize
}

/// The window this route's catalog or an earlier lookup already reported, without a request.
fn window_tokens(provider: &Provider) -> Option<usize> {
    let key = route_window_key(provider);
    WINDOWS
        .lock()
        .expect("context windows")
        .get(&key)
        .copied()
        .or_else(|| provider.model_context_length())
        .or_else(|| catalog_window(provider.config()))
}

/// How many prompt tokens the route can still take before [`budget`] compresses it.
///
/// `None` when no window is known yet: a caller then keeps its own static ceiling rather than
/// treating an unknown route as a full one. The fill fraction already reserves the reply.
pub(crate) fn headroom(provider: &Provider, used: usize) -> Option<usize> {
    window_tokens(provider).map(|window| ((window as f64 * FILL) as usize).saturating_sub(used))
}

/// The provider refused a request it considered too long: believe it over the catalog.
pub(crate) fn note_overflow(provider: &Provider, size: usize) -> usize {
    let key = route_window_key(provider);
    let mut windows = WINDOWS.lock().expect("context windows");
    let lowered = (size as f64 * 0.8) as usize;
    let window = windows.entry(key).or_insert(lowered);
    *window = (*window).min(lowered).max(1_024);
    (*window as f64 * FILL) as usize
}

/// The provider refused the body for its size in bytes. Shrink this request, but leave the
/// learned window alone: the conversation fit in tokens, and an image-heavy turn reaches a
/// byte cap at a size the window never described. Teaching the route a smaller window here
/// would keep every later turn short for the rest of the process.
pub(crate) fn trim_for_body_cap(provider: &Provider, size: usize) -> usize {
    let ceiling = window_tokens(provider)
        .map(|window| (window as f64 * FILL) as usize)
        .unwrap_or(size);
    (ceiling.min(size) * 3 / 4).max(1_024)
}

/// The budget to retry a refused request with. A byte cap only trims this request; every
/// other overflow also lowers what the route is believed to take.
pub(crate) fn overflow_budget(provider: &Provider, size: usize, error: &anyhow::Error) -> usize {
    if crate::provider::is_byte_cap(error) == Some(true) {
        trim_for_body_cap(provider, size)
    } else {
        note_overflow(provider, size)
    }
}

/// Bound optional standing context after assembling the native request.
pub(crate) fn ego_budget(provider: &Provider, used: usize) -> usize {
    let key = route_window_key(provider);
    let config = provider.config();
    let window = WINDOWS.lock().expect("context windows").get(&key).copied()
        .or_else(|| provider.model_context_length())
        .or_else(|| catalog_window(config))
        .unwrap_or_else(|| known_window(&config.model));
    let reserve = (window / 4).max(provider.options().max_output_tokens.unwrap_or_default() as usize);
    let usable = window.saturating_sub(reserve);
    (usable / 5).min(usable.saturating_sub(used))
}

pub(crate) fn is_overflow(error: &anyhow::Error) -> bool {
    if crate::loop_guard::output::is_loop(error) { return false; }
    if let Some(classified) = crate::provider::is_overflow(error) {
        return classified;
    }
    let text = format!("{error:#}").to_ascii_lowercase();
    crate::provider::is_context_overflow_text(&text)
}

/// The fallback window for callers which do not know the endpoint.
pub fn window_for(model: &str) -> usize { known_window(model) }

pub fn endpoint_window(config: &Config) -> usize {
    let learned = WINDOWS.lock().expect("context windows").get(&window_key(config)).copied();
    learned.or_else(|| catalog_window(config)).unwrap_or_else(|| known_window(&config.model))
}

/// Summarize everything but the latest turn now, at the user's request.
pub async fn compress_history(history: &mut History, config: Config, profile: &std::path::Path) -> Result<bool> {
    compress_history_in(history, config, profile, profile).await
}

pub async fn compress_history_in(history: &mut History, config: Config, profile: &Path, session: &Path) -> Result<bool> {
    compress_history_with_group(history, config, profile, session, None).await
}

pub async fn compress_history_with_group(
    history: &mut History, config: Config, profile: &Path, session: &Path, provider_group: Option<String>,
) -> Result<bool> {
    let mut options = saved_native_options(&config, Some(profile));
    options.provider_group = provider_group;
    compress_history_with_options(history, config, profile, session, options).await
}

/// The saved native route for a catalog-routed endpoint, for callers that have no desktop options bag.
fn saved_native_options(config: &Config, profile: Option<&Path>) -> crate::models::GenerationOptions {
    let mut options = crate::models::GenerationOptions::default();
    if config.kind.uses_catalog_route()
        && let Some(profile) = profile
        && let Ok(Some(route)) = crate::credentials::EndpointStore::open(&profile.join("providers"))
            .and_then(|store| store.native_route_for_config(config))
    {
        options.fill_native_route(&route);
    }
    options
}

/// Summarize with the same native route, reasoning metadata and conversation identity as the
/// chat that owns this history. Compaction must not silently fall back to Chat Completions or a
/// different `x-opencode-session` just because it runs outside a turn.
pub async fn compress_history_with_options(
    history: &mut History, config: Config, profile: &Path, session: &Path,
    options: crate::models::GenerationOptions,
) -> Result<bool> {
    compress_history_with_plugin(history, config, profile, session, options, None).await
}

/// Allow the owning gateway to supply its optional summary policy for manual compression.
pub async fn compress_history_with_plugin(
    history: &mut History, config: Config, profile: &Path, session: &Path,
    options: crate::models::GenerationOptions, plugin: Option<crate::prompt_cache::OptimizationPlugin>,
) -> Result<bool> {
    let settings = crate::settings::ProfileSettings::load(profile)?;
    let Some(latest) = history.turns.len().checked_sub(1) else { return Ok(false) };
    let provider = open_chat_route(config, profile, session, options).await?;
    let budget = turn_tokens(&history.turns[latest]).max(1_000);
    compress(history, latest, &provider, budget, settings.redact_secrets, session, plugin).await
}

/// The chat's own provider for maintenance that runs outside a turn.
pub(crate) async fn open_chat_route(
    config: Config, profile: &Path, session: &Path, mut options: models::GenerationOptions,
) -> Result<Provider> {
    if options.api_protocol.is_none() {
        let saved = saved_native_options(&config, Some(profile));
        options.fill_native_route(&saved.native_route());
    }
    if options.session_id.is_empty() {
        options.session_id = crate::provider::opencode_conversation_session(profile, session);
    }
    open_utility_route(utility_route(config, options)).await
}

/// The provider, group and session a utility call inherits from the chat.
fn utility_route(config: Config, mut options: models::GenerationOptions) -> ProviderRoute {
    let native = options.native_route();
    ProviderRoute {
        config,
        group: options.provider_group.take(),
        native,
        session_id: options.session_id,
        ..Default::default()
    }
}

/// One answer without tools, history or a saved conversation.
pub async fn oneshot(config: Config, instructions: &str, input: &str) -> Result<String> {
    oneshot_with_group(config, instructions, input, None).await
}

/// One answer on the chosen provider group, without tools or conversation writes.
pub async fn oneshot_with_group(config: Config, instructions: &str, input: &str, provider_group: Option<String>) -> Result<String> {
    let mut route = ProviderRoute::new(config, provider_group);
    let saved = saved_native_options(&route.config, crate::history::Store::default_dir().ok().as_deref());
    route.native = saved.native_route();
    oneshot_on_route(route, instructions, input)
        .await
        .map(|(text, _)| text)
}

/// One tool-free answer on an explicit model route, optionally bounded by response bytes.
pub async fn oneshot_with_options(
    config: Config,
    instructions: &str,
    input: &str,
    mut options: models::GenerationOptions,
    response_byte_limit: Option<usize>,
) -> Result<String> {
    if options.api_protocol.is_none() {
        let saved = saved_native_options(&config, crate::history::Store::default_dir().ok().as_deref());
        options.fill_native_route(&saved.native_route());
    }
    let resolved = Provider::resolve_config(config.clone()).await?;
    let provider = Provider::new_with_options(resolved, options)?
        .with_model_route().await?
        .renewing(&config);
    collect_oneshot(&provider, instructions, input, response_byte_limit).await
}

pub async fn oneshot_on_route(route: ProviderRoute, instructions: &str, input: &str) -> Result<(String, ModelIdentity)> {
    let provider = open_utility_route(route).await?;
    let text = collect_oneshot(&provider, instructions, input, None).await?;
    Ok((text, inference::effective_identity(&provider)))
}

async fn collect_oneshot(
    provider: &Provider, instructions: &str, input: &str, response_byte_limit: Option<usize>,
) -> Result<String> {
    let messages = vec![json!({"role":"system","content":instructions}), json!({"role":"user","content":input})];
    let mut text = String::new();
    provider.stream_with_evidence(messages, &[], |delta| {
        if let Some(limit) = response_byte_limit {
            anyhow::ensure!(delta.len() <= limit.saturating_sub(text.len()), "Model response exceeds the byte limit");
        }
        text.push_str(delta);
        Ok(())
    }).await?;
    Ok(text)
}

async fn open_utility_route(route: ProviderRoute) -> Result<Provider> {
    let resolved = Provider::resolve_config(route.config.clone()).await?;
    let mut options = models::GenerationOptions { provider_group: route.group, ..Default::default() };
    options.fill_native_route(&route.native);
    options.session_id = route.session_id;
    Ok(Provider::new_with_options(resolved, options)?
        .with_model_route().await?
        .override_wire(route.wire)?
        .renewing(&route.config))
}

/// `text` in pieces of at most `room` bytes, cut on character boundaries.
fn parts(text: &str, room: usize) -> impl Iterator<Item = &str> {
    let mut rest = text;
    std::iter::from_fn(move || {
        if rest.is_empty() {
            return None;
        }
        let cut = if rest.len() <= room { rest.len() } else { rest.floor_char_boundary(room).max(rest.ceil_char_boundary(1)) };
        let (part, after) = rest.split_at(cut);
        rest = after;
        Some(part)
    })
}

/// One turn as plain text for the summarizer.
fn describe(turn: &Turn, session: &Path) -> Result<String> {
    let turn = turn.accepted_view();
    let clip = |text: &str, max: usize| match text.len() > max {
        true => format!("{} […]", &text[..text.floor_char_boundary(max)]),
        false => text.to_owned(),
    };
    let mut out = format!("User: {}\n", turn.prompt);
    // What the prompt's @file, diff and URL references expanded to: the requirements they hold
    // must outlive the filename.
    if !turn.context.trim().is_empty() {
        out.push_str(&format!("Referenced content:\n{}\n", turn.context));
    }
    for attachment in &turn.attachments {
        out.push_str(&format!("Attached file {} ({})\n", attachment.name, attachment.media_type));
        if attachment.media_type == "text/plain" {
            let data = attachment.data(session)?;
            out.push_str(std::str::from_utf8(&data)?);
            out.push('\n');
        }
    }
    for entry in &turn.entries {
        match entry {
            Entry::User { text } => out.push_str(&format!("User: {text}\n")),
            Entry::Assistant { text, calls, .. } => {
                if !text.trim().is_empty() {
                    out.push_str(&format!("Agent: {}\n", clip(text, 8_000)));
                }
                for call in calls {
                    out.push_str(&format!("Agent requested {}: {}\n", call.name, clip(&call.arguments, 1_000)));
                }
            }
            Entry::Tool { name, result, approved, .. } => {
                let verdict = if *approved { "returned" } else { "(not run)" };
                out.push_str(&format!("{name} {verdict}: {}\n", clip(result, 2_000)));
            }
        }
    }
    match &turn.status {
        Status::Interrupted => out.push_str("(The user stopped this reply.)\n"),
        Status::Failed(_) => out.push_str("(This reply failed.)\n"),
        _ => {}
    }
    Ok(out)
}

fn turn_tokens(turn: &Turn) -> usize {
    let turn = turn.accepted_view();
    let entries: usize = turn.entries.iter().map(|entry| match entry {
        Entry::User { text } => text.len(),
        Entry::Assistant { text, calls, continuation } => text.len() + continuation.as_ref().map_or(0, |c| c.reasoning_content.len()) + calls.iter().map(|call| call.arguments.len() + call.name.len()).sum::<usize>(),
        Entry::Tool { result, content, .. } => content.as_ref().map_or(result.len(), |c| c.estimated_tokens() * 4),
    }).sum();
    (turn.prompt.len() + turn.context.len() + entries).div_ceil(4)
        + turn.attachments.iter().map(crate::attachment::Attachment::estimated_tokens).sum::<usize>()
}

/// The size of the conversation as it would be sent now.
pub(crate) fn conversation_size(history: &History, tools: &[Value]) -> usize {
    let (skipped, summary) = history.active_summary().map_or((0, 0), |summary| (summary.through, summary.text.len().div_ceil(4)));
    summary + history.turns[skipped..].iter().map(turn_tokens).sum::<usize>() + tools.iter().map(tokens).sum::<usize>()
}

/// How many leading turns to fold: everything except the running turn and as many of the turns
/// before it as fit in `keep` tokens.
fn fold_through(history: &History, running: usize, keep: usize) -> usize {
    let mut used = 0;
    let mut through = running;
    while through > 0 {
        used += turn_tokens(&history.turns[through - 1]);
        if used > keep {
            break;
        }
        through -= 1;
    }
    through
}

/// A single per-turn allowance shared by preflight, overflow, checkpoint and turn-limit recovery.
#[derive(Default)]
pub(crate) struct SummaryDispatchBudget {
    used: usize,
    pub(crate) plugin: bool,
    focus: Option<String>,
}

impl SummaryDispatchBudget {
    fn take(&mut self) -> bool {
        if self.used >= SUMMARY_DISPATCH_LIMIT {
            return false;
        }
        self.used += 1;
        true
    }
}

/// Summarize older turns so the next request is smaller. Returns whether anything changed.
pub(crate) async fn compress(
    history: &mut History, running: usize, provider: &Provider, budget: usize, redact: bool,
    session: &Path, plugin: Option<crate::prompt_cache::OptimizationPlugin>,
) -> Result<bool> {
    let mut dispatch_budget = SummaryDispatchBudget::default();
    compress_with_budget(history, running, provider, budget, redact, session, plugin, &mut dispatch_budget).await
}

/// Share at most two summary-model dispatches across every recovery path in one turn.
pub(crate) async fn compress_with_budget(
    history: &mut History, running: usize, provider: &Provider, budget: usize, redact: bool,
    session: &Path, plugin: Option<crate::prompt_cache::OptimizationPlugin>,
    dispatch_budget: &mut SummaryDispatchBudget,
) -> Result<bool> {
    if prepared::consume(history, running, provider, budget, redact, session, plugin.is_some()).await {
        return Ok(true);
    }
    Summarizer {
        provider, redact, timeout: SUMMARY_TIMEOUT, dispatch_budget, use_fallback: true,
    }.compact(history, running, budget, session).await
}

/// Explicit boundaries and focus never splice a differently scoped draft.
async fn compact_exact(
    history: &mut History, through: usize, provider: &Provider, redact: bool,
    session: &Path, focus: Option<&str>,
) -> Result<bool> {
    let size = conversation_size(history, &[]);
    let budget = budget(provider, size).await.min(DEFAULT_WINDOW.max(size));
    let mut allowance = SummaryDispatchBudget { focus: focus.map(str::to_owned), ..Default::default() };
    Summarizer {
        provider, redact, timeout: SUMMARY_TIMEOUT, dispatch_budget: &mut allowance, use_fallback: false,
    }.fold(history, through, budget, session).await
}

struct Summarizer<'a> {
    provider: &'a Provider,
    redact: bool,
    timeout: Duration,
    dispatch_budget: &'a mut SummaryDispatchBudget,
    use_fallback: bool,
}

impl Summarizer<'_> {
    async fn compact(&mut self, history: &mut History, running: usize, budget: usize, session: &Path) -> Result<bool> {
        if running > history.turns.len() { return Ok(false); }
        let through = fold_through(history, running, policy::retention(session, budget));
        self.fold(history, through, budget, session).await
    }

    async fn fold(&mut self, history: &mut History, through: usize, budget: usize, session: &Path) -> Result<bool> {
        let previous = history.active_summary();
        let already = previous.map_or(0, |summary| summary.through);
        if !policy::settled(history, already, through) { return Ok(false); }
        let compressions = previous.map_or(1, |s| s.compressions.max(1).saturating_add(1));
        let room = (budget / 2).clamp(1_000, 2 * 1024 * 1024) * 4;
        let text = self.summarize_range(history, already..through, room, session).await?;
        history.summary = Some(Summary { through, text, compressions });
        Ok(true)
    }

    /// A refusal and the corresponding tool request can straddle a chunk boundary.
    /// Keep the unfinished turn in the fallback range until every part is covered.
    async fn summarize_range(
        &mut self, history: &History, range: std::ops::Range<usize>, room: usize, session: &Path,
    ) -> Result<String> {
        let mut text = history.active_summary().map(|s| s.text.clone()).unwrap_or_default();
        let mut pending = range.clone();
        let mut piece = String::new();
        for index in range {
            let next = describe(&history.turns[index], session)?;
            for part in parts(&next, room) {
                if !piece.is_empty() && piece.len() + part.len() > room {
                    match self.request(session, &text, &piece).await {
                        Ok(reply) => {
                            text = reply;
                            pending.start = index;
                            piece.clear();
                        }
                        Err(error) if crate::loop_guard::output::is_loop(&error) => return Err(error),
                        Err(_) if self.use_fallback => {
                            return Ok(fallback::summary(&text, history, pending, self.redact));
                        }
                        Err(error) => return Err(error),
                    }
                }
                piece.push_str(part);
            }
            piece.push('\n');
        }
        match self.request(session, &text, &piece).await {
            Ok(reply) => Ok(reply),
            Err(error) if crate::loop_guard::output::is_loop(&error) => Err(error),
            Err(_) if self.use_fallback => Ok(fallback::summary(&text, history, pending, self.redact)),
            Err(error) => Err(error),
        }
    }

    async fn request(&mut self, session: &Path, previous: &str, piece: &str) -> Result<String> {
        anyhow::ensure!(
            self.dispatch_budget.take(),
            "Summary dispatch budget exhausted"
        );
        match tokio::time::timeout(
            self.timeout,
            ask(
                session,
                self.provider,
                previous,
                piece,
                self.redact,
                self.dispatch_budget.focus.as_deref(),
            ),
        )
        .await
        {
            Ok(result) => result,
            Err(_) => anyhow::bail!("Summary request timed out"),
        }
    }
}

fn summary_price(
    session: &Path,
    provider: &Provider,
) -> Result<Option<crate::prompt_cache::Rates>> {
    let (root, _) = crate::db::place(session);
    Ok(crate::settings::ProfileSettings::load(&root)?
        .prompt_cache_prices
        .into_iter()
        .find(|price| price.summary_matches(provider.config())))
}

fn summary_upper_cost(price: &crate::prompt_cache::Rates, bytes: usize, output: u64) -> u64 {
    let input = price
        .input
        .max(price.cache_read)
        .max(price.write_5m)
        .max(price.write_1h.unwrap_or_default());
    (input * bytes.saturating_add(512) as f64 + price.output * output as f64).ceil() as u64
}

fn summary_output_cap(
    provider: &Provider,
    price: Option<&crate::prompt_cache::Rates>,
) -> Result<Option<u64>> {
    let selected = provider.options().max_output_tokens.map(u64::from);
    let Some(limit) = price.and_then(|rate| rate.prepare_summary_budget_micros) else {
        return Ok(selected);
    };
    ensure!(
        limit > 0,
        "The configured summary spending limit forbids this request"
    );
    Ok(Some(selected.unwrap_or(1024).min(1024)))
}

fn check_summary_spend(
    session: &Path,
    provider: &Provider,
    messages: &[Value],
    output_cap: Option<u64>,
) -> Result<()> {
    let price = summary_price(session, provider)?;
    if let Some(price) = price.as_ref()
        && let Some(limit) = price.prepare_summary_budget_micros
    {
        ensure!(
            limit > 0,
            "The configured summary spending limit forbids this request"
        );
        let output =
            output_cap.context("The route cannot enforce the configured summary budget")?;
        ensure!(
            summary_upper_cost(price, serde_json::to_vec(messages)?.len(), output) <= limit,
            "The estimated summary request exceeds its configured spending limit"
        );
    }
    Ok(())
}

async fn ask(
    session: &Path,
    provider: &Provider,
    previous: &str,
    piece: &str,
    redact: bool,
    focus: Option<&str>,
) -> Result<String> {
    let messages = handoff::messages(previous, piece, redact, focus);
    let before = summary_price(session, provider)?;
    let cap = summary_output_cap(provider, before.as_ref())?;
    check_summary_spend(session, provider, &messages, cap)?;
    let (text, output) = provider.summarize_on_route(&messages, cap).await?;
    let current = summary_price(session, provider)?;
    if let Some(price) = current.as_ref()
        && let Some(limit) = price.prepare_summary_budget_micros
    {
        ensure!(
            limit > 0,
            "The configured summary spending limit changed during the request"
        );
        let usage = output
            .usage
            .context("The capped summary request did not report usage")?;
        ensure!(
            crate::prompt_cache::summary_cost(price, usage) <= limit,
            "The summary response exceeded its configured spending limit"
        );
    }
    ensure!(
        output.calls.is_empty(),
        "The summary model requested a tool"
    );
    ensure!(
        output.final_event,
        "The model ended its summary without a final stream event"
    );
    ensure!(!output.truncated, "The model truncated its summary");
    ensure!(
        output.maintenance_error.is_none(),
        "The summary stream did not complete"
    );
    ensure!(
        !text.trim().is_empty(),
        "The model returned an empty summary"
    );
    ensure!(
        text.len() <= 256 * 1024,
        "The model returned an oversized summary"
    );
    Ok(text.trim().to_owned())
}

mod fallback {
    //! Rebuild a small summary from stored entries when the provider is unavailable.
    //! Arguments, attachments and result text cannot impersonate a speaker or a verdict.
    use crate::history::{Entry, History};
    use crate::privacy;
    use std::collections::VecDeque;
    use std::ops::Range;

    const MAX_SUMMARY: usize = 16_384;
    const MAX_REFUSALS: usize = 4_096;

    /// Keep complete lines. A long exchange must not separate a refusal from
    /// the reference to its original result, or cut the words "not run" in half.
    #[derive(Default)]
    struct Lines {
        rows: VecDeque<String>,
        bytes: usize,
    }

    impl Lines {
        fn push(&mut self, mut row: String, limit: usize) {
            row.push('\n');
            self.bytes += row.len();
            self.rows.push_back(row);
            self.trim_to(limit);
        }

        fn trim_to(&mut self, limit: usize) {
            while self.bytes > limit {
                self.bytes -= self.rows.pop_front().unwrap().len();
            }
        }

        fn note(&mut self, speaker: &str, text: &str, redact: bool) {
            let text = excerpt(text, 400, redact);
            if !text.is_empty() {
                self.push(format!("{speaker}: {text}"), MAX_SUMMARY);
            }
        }
    }

    pub(super) fn summary(
        previous: &str,
        history: &History,
        range: Range<usize>,
        redact: bool,
    ) -> String {
        let mut notes = Lines::default();
        let mut refusals = Lines::default();
        let mut previous = previous.to_owned();
        if redact {
            privacy::redact(&mut previous);
        }
        for line in previous.lines() {
            // Keep long prose useful without starting a retained line mid-verdict.
            let end = line.floor_char_boundary(line.len().min(4096));
            notes.push(line[..end].to_owned(), MAX_SUMMARY);
        }
        for index in range {
            let turn = history.turns[index].accepted_view();
            notes.note("User", &turn.prompt, redact);
            for (offset, entry) in turn.entries.iter().enumerate() {
                match entry {
                    Entry::User { text } => notes.note("User", text, redact),
                    Entry::Assistant { text, .. } => notes.note("Agent", text, redact),
                    Entry::Tool { name, approved, .. } => {
                        let name = excerpt(name, 80, redact);
                        let reference = format!("transcript turn {}, entry {}", index + 1, offset + 1);
                        if *approved {
                            notes.push(format!("Tool {name} result in {reference}."), MAX_SUMMARY);
                        } else {
                            refusals.push(
                                format!("Tool {name} (not run). Approval declined or unavailable. See {reference}."),
                                MAX_REFUSALS,
                            );
                        }
                    }
                }
            }
        }
        notes.trim_to(MAX_SUMMARY - refusals.bytes);
        let text: String = notes.rows.into_iter().chain(refusals.rows).collect();
        text.trim().to_owned()
    }

    fn excerpt(text: &str, limit: usize, redact: bool) -> String {
        let mut cleaned;
        let text = if redact {
            cleaned = text.to_owned();
            privacy::redact(&mut cleaned);
            cleaned.as_str()
        } else {
            text
        };
        let prefix = &text[..text.floor_char_boundary(limit.min(text.len()))];
        prefix.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    #[cfg(test)]
    mod tests;
}

/// Shorten the oldest tool results of a request until it fits, keeping the newest ones whole.
pub(crate) fn shorten_tool_results(messages: &mut [Value], tools: &[Value], budget: usize) {
    handoff::prune(messages, tools, budget);
}

#[cfg(test)]
#[path = "context/manual/tests.rs"]
mod manual_tests;

#[cfg(test)]
mod tests;
