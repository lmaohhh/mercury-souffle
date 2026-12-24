//! Classify provider refusals by the limit that a compacted request can change.
//!
//! Providers reuse HTTP 400 and 413 for request-body byte caps, context limits, timed
//! quotas, and deterministic validation failures. Keep those cases separate so byte
//! pressure can compact once without teaching the route a token window it never hit.

use fancy_regex::Regex;
use std::sync::LazyLock;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Limit {
    Bytes,
    Tokens,
    RateLimit,
    Quota,
}

const PAYLOAD_CAPS: &[&str] = &[
    "request entity too large",
    "payload too large",
    "error code: 413",
    "request_too_large",
    "request exceeds the maximum size",
];

const THROTTLES: &[&str] = &[
    "rate limit",
    "rate_limit",
    "too many requests",
    "throttled",
    "requests per minute",
    "tokens per minute",
    "requests per day",
    "try again",
    "please retry after",
    "resource exhausted",
    "resource_exhausted",
    "resource-exhausted",
    "resourceexhausted",
    "rate increased too quickly",
    "throttlingexception",
    "too many concurrent requests",
    "servicequotaexceededexception",
    "throttling",
];

static BYTE_SIZE_SUBJECT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?<!response )\b(?:(?:request ?size|(?:request )?(?:body|payload) size)(?: is)? (?:exceed|too large|too big)",
        r"|request body(?: is)? too large|(?:request )?payload(?: is)? too large",
        r"|\b(?:decoded|request) body exceeds \d+ bytes",
        r"|\bthe message size (?:\(\d+ bytes?\) )?(?:is )?exceeds? \d+(?:\.\d+)?\s*(?:bytes?|[kmg]i?b)\b",
        r"|make sure your payload is below)",
    ))
    .expect("byte-size subject")
});

static OVERFLOW_VERB: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"exceed|too large|too big|too long|payload is below").expect("overflow verb")
});

static TOKEN_CAP: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"\(tpm\)",
        r"|\b(?:\d[\d,]*[km]?\s*tokens?|tokens?\s*(?:per minute|/min|limit)|too many tokens",
        r"|prompt is too long|context[_ ](?:length|window)(?:_exceeded)?|context size|maximum context",
        r"|input token count)\b",
    ))
    .expect("token cap")
});

static OTHER_MAX_SIZE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"maximum size (?:allowed for\b|of \d+\s+(?!bytes?\b|[kmg]i?b\b))")
        .expect("other maximum")
});

static BYTES: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b\d+(?:\.\d+)?\s*(?:bytes?|[kmg]i?b)\b").expect("byte quantity")
});

static TIMED_QUOTA: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b(?:tokens?|requests?)\s*(?:/\s*|per\s+)(?:seconds?|minutes?|hours?|days?|sec|min|hr|[smhd])\b|\b[tr]p[smhd]\b")
        .expect("timed quota")
});

fn found(pattern: &Regex, text: &str) -> bool {
    pattern.is_match(text).unwrap_or(false)
}

fn names_payload(text: &str) -> bool {
    !text.contains("response payload") && PAYLOAD_CAPS.iter().any(|cap| text.contains(cap))
}

fn names_throttle(text: &str) -> bool {
    THROTTLES.iter().any(|throttle| text.contains(throttle)) || found(&TIMED_QUOTA, text)
}

/// Ignore generic retry advice when it accompanies an explicit context-capacity error.
fn names_explicit_throttle(text: &str) -> bool {
    THROTTLES
        .iter()
        .any(|throttle| *throttle != "try again" && text.contains(*throttle))
        || found(&TIMED_QUOTA, text)
}

fn names_quota(text: &str) -> bool {
    [
        "quota",
        "billing",
        "credits",
        "usage limit",
        "usage_limit",
        "account limit",
    ]
    .iter()
    .any(|word| text.contains(word))
}

pub(crate) fn is_explicit_auth(text: &str) -> bool {
    [
        "incorrect api key provided",
        "api key not valid",
        "no connected db",
        "no api key passed in",
    ]
    .iter()
    .any(|phrase| text.contains(phrase))
}

fn request_byte_quantity(text: &str) -> bool {
    found(&BYTES, text)
        && [
            "request body",
            "request payload",
            "request size",
            "decoded body",
            "message size",
            "payload",
        ]
        .iter()
        .any(|subject| text.contains(subject))
}

/// True when the message names the whole request body as too large.
pub(crate) fn byte_cap(message: &str) -> bool {
    let text = message.to_ascii_lowercase();
    if !found(&OVERFLOW_VERB, &text) {
        return false;
    }
    if request_byte_quantity(&text) {
        return true;
    }
    // Some providers call a serialized input body an "input" rather than a request body.
    // A byte unit makes this a body-cap signal; the bare input-too-long wording remains a
    // token/context overflow below.
    if found(&BYTES, &text) && text.contains("input is too long") {
        return true;
    }
    if found(&TOKEN_CAP, &text) {
        return false;
    }
    if found(&BYTE_SIZE_SUBJECT, &text) {
        return true;
    }
    let content_length = ["content length", "content-length"]
        .iter()
        .any(|subject| text.contains(subject) && !text.contains(&format!("response {subject}")));
    content_length
        && text
            .split(|character: char| !(character.is_ascii_alphanumeric() || character == '_'))
            .any(|word| matches!(word, "request" | "requestsize" | "byte" | "bytes"))
}

/// Explicit input/context overflow wordings. This intentionally omits the generic large-session
/// 400 heuristic: a short unrelated provider rejection must not trigger destructive compaction.
pub(crate) fn is_context_overflow(text: &str) -> bool {
    let input_length = (text.contains("requested input length")
        && (text.contains("maximum input length") || text.contains("exceed")))
        || text.contains("range of input length should")
        || text.contains("must be less than max_seq_len")
        || text.contains("maximum allowed input length")
        || (text.contains("input length") && text.contains("exceeds maximum"));
    let tgi_inputs = text.contains("inputs")
        && (text.contains("max_new_tokens")
            || text.contains("must have less than")
            || text.contains("tokens"));
    input_length
        || tgi_inputs
        || [
            "context length",
            "context_length",
            "context window",
            "context_window",
            "maximum context",
            "prompt is too long",
            "too many tokens",
            "input is too long",
            "input token count",
        ]
        .iter()
        .any(|needle| text.contains(needle))
}

fn explicit_context_limit(text: &str) -> bool {
    [
        "requested input length",
        "maximum input length",
        "range of input length",
        "max_seq_len",
        "maximum allowed input length",
        "context length",
        "context_length",
        "context window",
        "context_window",
        "maximum context",
        "prompt is too long",
        "input is too long",
        "input token count",
    ]
    .iter()
    .any(|needle| text.contains(needle))
}

fn component_size_error(text: &str, component: &str) -> bool {
    text.contains(component)
        && [
            "size",
            "length",
            "large",
            "big",
            "long",
            "exceed",
            "maximum",
            "invalid",
            "unsupported",
            "content",
            "dimension",
            "patch",
            "corrupt",
            "level",
            "effort",
            "token",
        ]
        .iter()
        .any(|word| text.contains(word))
}

/// These failures cannot be repaired by shrinking conversation history.
pub(crate) fn is_non_compactable(text: &str) -> bool {
    [
        "response body",
        "response payload",
        "response size",
        "response content-length",
        "response content length",
        "response_size",
        "response_content_length",
        "output body",
        "output payload",
        "output size",
        "output content-length",
        "output content length",
        "output_size",
        "output_content_length",
        "completion body",
        "completion payload",
        "completion size",
        "completion content-length",
        "completion content length",
        "completion_size",
        "completion_content_length",
    ]
    .iter()
    .any(|needle| text.contains(needle))
        || (text.contains("response")
            && [
                "too large",
                "too long",
                "exceed",
                "maximum",
                "bytes",
                "length",
                "limit",
            ]
            .iter()
            .any(|word| text.contains(word)))
        || [
            "image",
            "audio",
            "video",
            "media",
            "multimodal",
            "system",
            "output",
            "completion",
        ]
        .iter()
        .any(|component| component_size_error(text, component))
        || ["tool", "function", "tool_call"]
            .iter()
            .any(|component| component_size_error(text, component))
        || ["reasoning", "thinking"]
            .iter()
            .any(|component| component_size_error(text, component))
        || [
            "reasoning_effort",
            "reasoning effort",
            "thinking_budget",
            "thinking budget",
        ]
        .iter()
        .any(|needle| text.contains(needle))
        || text.contains("encrypted")
        || text.contains("page_size")
        || (text.contains("field")
            && [
                "size", "length", "large", "long", "exceed", "maximum", "limit", "token",
            ]
            .iter()
            .any(|word| text.contains(word)))
        || (text.contains("parameter")
            && ["size", "length", "page"]
                .iter()
                .any(|word| text.contains(word)))
}

/// Structured size/component errors cannot be repaired by trimming conversation history.
pub(crate) fn is_non_compactable_code(code: &str) -> bool {
    let code = code.to_ascii_lowercase();
    if code.contains("encrypted") {
        return true;
    }
    let component = [
        "response",
        "output",
        "completion",
        "image",
        "audio",
        "video",
        "media",
        "tool",
        "function",
        "system",
        "reasoning",
        "thinking",
        "field",
    ]
    .iter()
    .any(|component| code.contains(component));
    component
        && [
            "size",
            "length",
            "large",
            "big",
            "long",
            "limit",
            "token",
            "exceed",
            "overflow",
            "invalid",
            "unsupported",
            "forbidden",
        ]
        .iter()
        .any(|signal| code.contains(signal))
}

pub(crate) fn is_malformed(text: &str) -> bool {
    [
        "invalid_request_body",
        "invalid request body",
        "unknown parameter",
        "unsupported parameter",
        "empty content",
        "missing user query",
        "missing user message",
        "malformed request",
        "invalid message",
        "invalid role",
        "unsupported model",
        "content policy",
        "policy violation",
        "not entitled",
        "entitlement",
    ]
    .iter()
    .any(|needle| text.contains(needle))
}

/// Classify a status/message pair when it names a request limit. A structured size code is
/// treated like 413 for this decision, while the original status remains on ProviderFailure.
pub(super) fn classify(
    status: Option<u16>,
    message: &str,
    size_code: bool,
    context_code: bool,
    malformed_code: bool,
    non_compactable_code: bool,
) -> Option<super::FailureKind> {
    let status = size_code.then_some(413).or(status);
    let context = context_code || is_context_overflow(message);
    let malformed = malformed_code || is_malformed(message);
    if non_compactable_code || is_non_compactable(message) {
        return Some(super::FailureKind::Rejection);
    }
    // A structured whole-request size code outranks conflicting message wording.
    if size_code {
        return Some(super::FailureKind::BodyTooLarge);
    }
    // Keep explicit byte/quota/rate evidence, but don't let a bare 413 override a context code.
    let suppress_ambiguous_413 = context_code && status == Some(413);
    let limit = refused(status, message, suppress_ambiguous_413, context);
    // A bare 413 is a byte-cap fallback, not evidence that an invalid request body can
    // be repaired by shortening the conversation. Explicit byte codes/prose still win.
    if malformed && !context && !size_code && status == Some(413) && !byte_cap(message) {
        return Some(super::FailureKind::Rejection);
    }
    if malformed && !context && limit.is_none() {
        return Some(super::FailureKind::Rejection);
    }
    if let Some(limit) = limit {
        return Some(match limit {
            Limit::Bytes => super::FailureKind::BodyTooLarge,
            Limit::Tokens => super::FailureKind::Overflow,
            Limit::RateLimit => super::FailureKind::RateLimit,
            Limit::Quota => super::FailureKind::Quota,
        });
    }
    if context {
        return Some(super::FailureKind::Overflow);
    }
    malformed.then_some(super::FailureKind::Rejection)
}

fn refused(
    status: Option<u16>,
    message: &str,
    suppress_ambiguous_413: bool,
    context: bool,
) -> Option<Limit> {
    let text = message.to_ascii_lowercase();
    match status {
        Some(413) if request_byte_quantity(&text) || byte_cap(&text) => Some(Limit::Bytes),
        Some(413) if found(&BYTES, &text) && text.contains("input is too long") => {
            Some(Limit::Bytes)
        }
        Some(413) if names_explicit_throttle(&text) => Some(Limit::RateLimit),
        Some(413) if names_quota(&text) => Some(Limit::Quota),
        Some(413) if explicit_context_limit(&text) && !found(&TIMED_QUOTA, &text) => {
            Some(Limit::Tokens)
        }
        Some(413) if is_context_overflow(&text) => Some(Limit::Tokens),
        Some(413) if found(&TOKEN_CAP, &text) && !names_throttle(&text) && !names_quota(&text) => {
            Some(Limit::Tokens)
        }
        Some(413) if !suppress_ambiguous_413 && names_throttle(&text) => Some(Limit::RateLimit),
        Some(413) if !suppress_ambiguous_413 && found(&BYTES, &text) => Some(Limit::Bytes),
        Some(413) if !suppress_ambiguous_413 && names_payload(&text) => Some(Limit::Bytes),
        Some(413) if text.contains("input is too long") => Some(Limit::Tokens),
        Some(413) if !suppress_ambiguous_413 => Some(Limit::Bytes),
        Some(400) if byte_cap(&text) => Some(Limit::Bytes),
        Some(400)
            if names_payload(&text)
                && !found(&TOKEN_CAP, &text)
                && !found(&OTHER_MAX_SIZE, &text) =>
        {
            Some(Limit::Bytes)
        }
        Some(400) if names_explicit_throttle(&text) => Some(Limit::RateLimit),
        Some(400) if !context && names_throttle(&text) => Some(Limit::RateLimit),
        Some(400) if names_quota(&text) => Some(Limit::Quota),
        None if byte_cap(&text) => Some(Limit::Bytes),
        _ => None,
    }
}
