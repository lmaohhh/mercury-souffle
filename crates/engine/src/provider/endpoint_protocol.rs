//! Endpoint-owned generic wire policy, separate from provider identity and model catalog routes.
use super::{Config, Protocol, ProviderKind, Url, is_codex_subscription_url};
use anyhow::{Result, ensure};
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

    pub(super) fn protocol(self) -> Protocol {
        match self {
            Self::ChatCompletions => Protocol::OpenAi,
            Self::Responses => Protocol::Responses,
            Self::Messages => Protocol::Anthropic,
        }
    }
}

impl From<Protocol> for EndpointProtocol {
    fn from(protocol: Protocol) -> Self {
        match protocol {
            Protocol::OpenAi => Self::ChatCompletions,
            Protocol::Responses => Self::Responses,
            Protocol::Anthropic => Self::Messages,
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

impl Config {
    /// OAuth/subscription and provider-managed routes keep their own protocol and auth policy.
    /// Official OpenAI/Anthropic API keys remain ordinary generic endpoints.
    pub fn endpoint_protocol_editable(&self) -> bool {
        self.kind == ProviderKind::Auto
            && !crate::portal::is_portal(&self.base_url)
            && !self.is_codex_subscription()
            && !(self.api_key.trim().is_empty() && crate::accounts::CATALOG.iter().any(|account|
                account.base_url == self.base_url.trim().trim_end_matches('/')))
    }

    pub(super) fn is_codex_subscription(&self) -> bool {
        self.kind.is_auto() && Url::parse(self.base_url.trim()).is_ok_and(|url| is_codex_subscription_url(&url))
    }

    pub fn endpoint_route_preview(&self, options: &crate::models::GenerationOptions) -> Result<EndpointRoutePreview> {
        self.validated_base_url()?;
        let (mut protocol, mut url) = if self.kind.is_opencode_go() {
            self.opencode_go_native_endpoint(options.api_protocol.as_deref(), options.api_base_url.as_deref())?
        } else if self.kind.is_commandcode() {
            self.commandcode_native_endpoint(options.api_protocol.as_deref())?
        } else {
            self.endpoint_for_group(options.provider_group.as_deref(), true)?
        };
        let catalog_pending = self.kind == ProviderKind::CliProxyApi && self.proxy_preview_wire(options).is_none();
        if let Some(wire) = self.proxy_preview_wire(options).filter(|_| self.kind == ProviderKind::CliProxyApi) {
            let base = url.path().strip_suffix(protocol.path()).unwrap_or(url.path());
            let path = format!("{base}{}", Protocol::from(wire).path());
            url.set_path(&path);
            protocol = wire.into();
        }
        Ok(EndpointRoutePreview { protocol: protocol.into(), path: url.path().into(), managed: !self.endpoint_protocol_editable(), catalog_pending })
    }

    fn proxy_preview_wire(&self, options: &crate::models::GenerationOptions) -> Option<crate::cliproxyapi::Wire> {
        let settings = self.cliproxyapi.as_deref()?;
        settings.selected_route(&self.model, options.provider_group.as_deref()).and_then(|selection| selection.wire)
            .or_else(|| settings.groups.get(options.provider_group.as_deref()?).and_then(|group| group.api_mode))
    }

    /// Validate without modifying saved controls or constructing an HTTP client.
    pub fn validate_endpoint_options(&self, options: &crate::models::GenerationOptions) -> Result<()> {
        options.validate()?;
        let Some(protocol) = self.endpoint_protocol.filter(|_| self.endpoint_protocol_editable()) else { return Ok(()); };
        let mut body = serde_json::json!({});
        match protocol {
            EndpointProtocol::Responses => {
                ensure!(options.temperature.is_none() && !options.fast, "Generic Responses does not support the saved temperature or fast setting; change those controls before saving");
                options.apply_responses(&mut body)
            }
            EndpointProtocol::Messages => {
                ensure!(!options.fast, "Generic Messages does not support the saved fast setting; change that control before saving");
                options.apply(&mut body, true)
            }
            EndpointProtocol::ChatCompletions => options.apply(&mut body, false),
        }
    }

    pub(super) fn explicit_generic_endpoint(&self, mut url: Url) -> Option<(Protocol, Url)> {
        let protocol = self.endpoint_protocol.filter(|_| self.endpoint_protocol_editable())?.protocol();
        let original = url.path().trim_end_matches('/');
        let base = ["/chat/completions", "/responses", "/messages"].iter()
            .find_map(|suffix| original.strip_suffix(suffix))
            .unwrap_or(if original.is_empty() { "/v1" } else { original });
        // A full root /responses is an explicit root, unlike a host-only base.
        let path = format!("{base}{}", protocol.path());
        url.set_path(&path);
        Some((protocol, url))
    }
}
