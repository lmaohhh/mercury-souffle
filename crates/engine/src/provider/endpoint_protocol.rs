//! Endpoint-owned generic wire policy, separate from provider identity and model catalog routes.
use reqwest::Url;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum EndpointProtocol {
    ChatCompletions,
    Responses,
    Messages,
}

impl EndpointProtocol {
    pub const ALL: [Self; 3] = [Self::ChatCompletions, Self::Responses, Self::Messages];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::ChatCompletions => "chat-completions",
            Self::Responses => "responses",
            Self::Messages => "messages",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::ChatCompletions => "Chat Completions",
            Self::Responses => "Responses",
            Self::Messages => "Messages",
        }
    }

    fn path(self) -> &'static str {
        match self {
            Self::ChatCompletions => "/chat/completions",
            Self::Responses => "/responses",
            Self::Messages => "/messages",
        }
    }
}

/// Safe display data only: never includes a host's credentials, query, fragment or key.
pub struct EndpointRoutePreview {
    pub protocol: EndpointProtocol,
    pub path: String,
    pub managed: bool,
    /// A managed proxy must resolve its model catalog before the effective wire is known.
    pub catalog_pending: bool,
}

/// Replace only a terminal known wire suffix. The caller owns validation, identity and auth.
pub(super) fn explicit_endpoint(mut url: Url, choice: EndpointProtocol) -> Url {
    let original = url.path().trim_end_matches('/');
    let base = ["/chat/completions", "/responses", "/messages"].iter()
        .find_map(|suffix| original.strip_suffix(suffix))
        .unwrap_or(if original.is_empty() { "/v1" } else { original });
    // A full root /responses is an explicit root, unlike a host-only base.
    let path = format!("{base}{}", choice.path());
    url.set_path(&path);
    url
}
