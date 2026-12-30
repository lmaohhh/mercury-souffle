//! Native control authority for an explicit local managed Save/selection.
//! The existing same-user pipe/socket and owner identity checks protect keys;
//! this verb is deliberately absent from the remote/WebSocket RPC inventory.
use super::{OwnerConnection, ensure_local, provider_identity};
#[cfg(test)]
use super::{discover, ensure_configured, GatewayClient, fs};
use anyhow::{Context, Result, ensure};
use mercury_engine::Config;
use serde_json::{Value, json};
use std::{path::Path, sync::Arc};
use mercury_engine::{ProviderKind, cliproxyapi::CliproxyApiOptions};

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ManagedApply {
    profile_id: String,
    instance_id: String,
    configuration: String,
    base_url: String,
    model: String,
    api_key: String,
    cliproxyapi: Option<CliproxyApiOptions>,
}

fn parameters(owner: &OwnerConnection, provider: &Config) -> Value {
    let mut params = owner.identity();
    params["configuration"] = json!(provider_identity(provider, owner.instance_id()));
    params["base_url"] = json!(provider.base_url);
    params["model"] = json!(provider.model);
    params["api_key"] = json!(provider.api_key);
    params["cliproxyapi"] = json!(provider.cliproxyapi.as_deref());
    params
}

/// Explicit managed Save/selection only. Ordinary reconnect/session sync keeps
/// using digest-only ensure_configured, so it cannot restore a removed key.
/// Replaces persisted ACTIVE and idle session configs before acknowledging;
/// never deletes ACTIVE or changes the gateway's saved-key boot precedence.
pub async fn apply_managed_provider(root: &Path, provider: &Config) -> Result<OwnerConnection> {
    ensure!(provider.kind == ProviderKind::CliProxyApi && provider.endpoint_protocol.is_none(),
        "Use the managed CLIProxyAPI configuration");
    provider.validate()?;
    let owner = ensure_local(root, provider).await?;
    ensure!(owner.is_native(), "Change provider settings through the existing gateway's own controls");
    let reply = owner.request("rust.apply-managed-provider", parameters(&owner, provider)).await?;
    ensure!(reply["configured"] == true, "The gateway did not acknowledge provider configuration");
    Ok(owner)
}

/// Decode only native wire/identity data. The owner retains admission and
/// current-provider coordination; the provider owner commits the transaction.
pub(super) fn parse(params: &Value, home: &str, instance: &str) -> Result<(String, Config)> {
    let body: ManagedApply = serde_json::from_value(params.clone())
        .context("Invalid managed provider settings")?;
    ensure!(body.profile_id == home && body.instance_id == instance, "owner_identity_mismatch");
    let config = Config {
        base_url: body.base_url,
        model: body.model,
        api_key: body.api_key,
        kind: ProviderKind::CliProxyApi,
        cliproxyapi: body.cliproxyapi.map(Arc::new),
        ..Default::default()
    };
    ensure!(body.configuration == provider_identity(&config, instance), "Invalid provider configuration");
    Ok((body.configuration, config))
}

#[cfg(test)]
#[path = "managed_provider_tests.rs"]
mod tests;
