//! Explicit local CLIProxyAPI apply; never an alternative provider.set validator.
use super::*;

pub(crate) async fn apply(shared: &Shared, config: Config) -> RpcResult {
    if config.kind != ProviderKind::CliProxyApi || config.endpoint_protocol.is_some() {
        return Err(RpcError::invalid("Use the managed CLIProxyAPI configuration"));
    }
    config.validate().map_err(|error| RpcError::from(invalid(error)))?;
    let sessions = shared.sessions.lock().await;
    let _admissions = lock(&shared.admissions);
    if !shared.is_accepting_work() {
        return Err(RpcError::invalid("owner_draining"));
    }
    if provider_busy(shared, &sessions).map_err(RpcError::from)? {
        return Err(Error::Busy(BUSY_MESSAGE.into()).into());
    }
    // An explicit empty key is saved verbatim, never retained from ACTIVE or
    // recovered from the environment. Managed model/group routing stays typed.
    commit_provider(shared, &sessions, config, NativeRoute::default())?;
    Ok(json!({"configured":true}))
}
