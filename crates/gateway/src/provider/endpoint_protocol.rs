//! Missing, null and explicit endpoint policy have different update semantics.
use super::*;
use mercury_engine::EndpointProtocol;
use serde::Deserializer;

pub(super) fn deserialize_update<'de, D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Option<Option<EndpointProtocol>>, D::Error> {
    Option::<EndpointProtocol>::deserialize(deserializer).map(Some)
}


/// Validated request fields, resolved against the current provider only while its owner locks are held.
pub(super) struct Candidate {
    base_url: String,
    model: String,
    supplied: String,
    kind: ProviderKind,
    update: Option<Option<EndpointProtocol>>,
    route: NativeRoute,
}

impl Candidate {
    pub(super) fn parse(body: Configure) -> std::result::Result<Self, Error> {
        if body.base_url.trim().len() > MAX_URL { return Err(invalid("Enter a provider base URL up to 2048 characters")); }
        if !matches!(body.kind, ProviderKind::Auto | ProviderKind::OpenCodeGo | ProviderKind::CommandCode) {
            return Err(invalid("This provider kind cannot be configured remotely"));
        }
        let base_url = scope_for(body.base_url.trim(), body.kind).map_err(invalid)?;
        let model = body.model.trim().to_owned();
        if model.is_empty() || model.len() > MAX_MODEL { return Err(invalid("Enter a model ID up to 512 characters")); }
        let supplied = body.api_key.as_deref().unwrap_or_default().trim().to_owned();
        if supplied.len() > 4096 { return Err(invalid("Enter an API key up to 4096 characters")); }
        let route = native_route(&body)?;
        Ok(Self { base_url, model, supplied, kind:body.kind, update:body.endpoint_protocol, route })
    }

    pub(super) fn resolve(self, current: Config, current_route: NativeRoute) -> std::result::Result<(Config, NativeRoute), Error> {
        let same = self.kind == current.kind && Some(self.base_url.clone()) == scope_for(&current.base_url,current.kind).ok();
        let endpoint_protocol = self.update.unwrap_or(if same { current.endpoint_protocol } else { None });
        let route = if same && !self.kind.uses_catalog_route() { current_route } else { self.route };
        let api_key = retained_key(self.supplied, same, &current.api_key)?;
        let config = Config { base_url:self.base_url, model:self.model, api_key, kind:self.kind, endpoint_protocol,
            ..if same { current } else { Config::default() } };
        config.validate().map_err(invalid)?;
        if self.update.flatten().is_some() && !config.endpoint_protocol_editable() {
            return Err(invalid("This provider manages its API format; use its sign-in or specialized controls"));
        }
        Ok((config,route))
    }
}

fn retained_key(supplied: String, same: bool, current: &str) -> std::result::Result<String, Error> {
    if !supplied.is_empty() { return Ok(supplied); }
    if same { return Ok(current.to_owned()); }
    if current.is_empty() { return Ok(String::new()); }
    Err(invalid("Enter the API key for the new endpoint"))
}

fn native_route(body: &Configure) -> std::result::Result<NativeRoute, Error> {
    let protocol = optional_text(body.protocol.clone());
    if protocol.is_some() && !body.kind.uses_catalog_route() { return Err(invalid("Unsupported provider protocol")); }
    let route = body.kind.uses_catalog_route().then(|| NativeRoute {
        protocol, base_url:optional_text(body.api_base_url.clone()), reasoning_field:optional_text(body.reasoning_field.clone()),
        reasoning_efforts:body.reasoning_efforts.clone(), zdr:!body.kind.is_commandcode() || body.zdr.unwrap_or(true),
    }).unwrap_or_default();
    route.validate().map_err(invalid)?;
    Ok(route)
}

#[cfg(test)]
mod tests;
