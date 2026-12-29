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

pub(super) fn validate_sessions(config: &Config, sessions: &HashMap<String, Arc<LiveSession>>) -> std::result::Result<(), Error> {
    for session in sessions.values() {
        let settings = lock(&session.settings);
        if settings.model_endpoint.is_none() { config.validate_endpoint_options(&settings.generation_options).map_err(invalid)?; }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::tests::gateway_config;

    #[tokio::test]
    async fn endpoint_protocol_missing_null_restart_and_invalid_are_distinct() {
        let dir = tempfile::tempdir().unwrap();
        let gateway = Gateway::start(gateway_config(dir.path())).await.unwrap();
        let base = "https://example.test/v1/responses";
        for protocol in ["chat-completions", "responses", "messages"] {
            let result = set(&gateway.shared, &json!({"base_url":base,"model":"fixture","api_key":"fixture-key","endpoint_protocol":protocol})).await.unwrap();
            assert_eq!(result["endpoint_protocol"], protocol);
            assert!(!result.to_string().contains("fixture-key"));
            let retained = set(&gateway.shared, &json!({"base_url":base,"model":"edited-model"})).await.unwrap();
            assert_eq!(retained["endpoint_protocol"], protocol);
            let (saved, _) = load(dir.path()).unwrap().unwrap();
            assert_eq!(saved.endpoint_protocol.unwrap().as_str(), protocol);
            assert_eq!(saved.api_key, "fixture-key");
        }
        let before = std::fs::read(dir.path().join("providers/endpoints.json")).unwrap();
        for protocol in ["unknown", "auto", "Responses"] {
            assert!(set(&gateway.shared, &json!({"base_url":base,"model":"fixture","endpoint_protocol":protocol})).await.is_err());
            assert_eq!(std::fs::read(dir.path().join("providers/endpoints.json")).unwrap(), before);
        }
        assert!(set(&gateway.shared, &json!({"base_url":"https://other.test/v1","model":"fixture"})).await.is_err());
        let cleared = set(&gateway.shared, &json!({"base_url":base,"model":"fixture","endpoint_protocol":null})).await.unwrap();
        assert!(cleared["endpoint_protocol"].is_null());
        set(&gateway.shared, &json!({"base_url":base,"model":"fixture","endpoint_protocol":"responses"})).await.unwrap();
        gateway.shutdown().await.unwrap();
        let gateway = Gateway::start(gateway_config(dir.path())).await.unwrap();
        assert_eq!(get(&gateway.shared)["endpoint_protocol"], "responses");
        let other = set(&gateway.shared, &json!({"base_url":"https://other.test/v1","model":"fixture","api_key":"other-key"})).await.unwrap();
        assert!(other["endpoint_protocol"].is_null(), "a different endpoint never inherits the choice");
        gateway.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn generic_endpoint_save_preserves_opaque_native_route() {
        let dir = tempfile::tempdir().unwrap();
        let gateway = Gateway::start(gateway_config(dir.path())).await.unwrap();
        let opaque = NativeRoute { protocol: Some("future-vendor".into()), reasoning_field: Some("opaque_reasoning".into()), ..Default::default() };
        let current = gateway.shared.provider();
        store(dir.path()).unwrap().save_with_route(ACTIVE, ACTIVE_NAME, &current, &opaque).unwrap();
        gateway.shared.replace_provider(current.clone(), opaque.clone(), Source::Profile);
        set(&gateway.shared, &json!({"base_url":current.base_url,"model":current.model,"endpoint_protocol":"responses"})).await.unwrap();
        assert_eq!(load(dir.path()).unwrap().unwrap().1, opaque);
        gateway.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn explicit_protocol_save_obeys_busy_and_preserves_unsupported_options() {
        let dir=tempfile::tempdir().unwrap();
        let gateway=Gateway::start(gateway_config(dir.path())).await.unwrap();
        let summary=gateway.shared.library.create_session(None,None).unwrap();
        let session=gateway.shared.session(&summary.id).await.unwrap();
        let body=json!({"base_url":"http://127.0.0.1:1/v1","model":"fixture","endpoint_protocol":"responses"});
        lock(&session.view).running=true;
        let busy=set(&gateway.shared,&body).await.unwrap_err();
        assert_eq!(busy.data["reason"],"provider_busy");
        assert!(gateway.shared.provider().endpoint_protocol.is_none());
        lock(&session.view).running=false;
        lock(&session.settings).generation_options.temperature=Some(0.5);
        let error=set(&gateway.shared,&body).await.unwrap_err();
        assert!(error.message.contains("temperature or fast"));
        assert!(gateway.shared.provider().endpoint_protocol.is_none());
        assert_eq!(lock(&session.settings).generation_options.temperature,Some(0.5));
        assert!(!dir.path().join("providers/endpoints.json").exists());
        drop(session);
        gateway.shutdown().await.unwrap();
    }

    #[test]
    fn explicit_protocol_is_part_of_saved_session_admission_authority() {
        let home=tempfile::tempdir().unwrap();
        let base=Config { base_url:"https://example.test/v1".into(),model:"fixture".into(),api_key:"fixture-key".into(),..Default::default() };
        let endpoint=crate::provider_catalog::ModelEndpoint::new(None,&base).unwrap();
        assert!(endpoint.load(home.path(),&base).is_ok());
        for protocol in EndpointProtocol::ALL {
            let changed=Config { endpoint_protocol:Some(protocol),..base.clone() };
            assert!(endpoint.load(home.path(),&changed).is_err(),"an old admitted route is not silently rerouted");
            let fresh=crate::provider_catalog::ModelEndpoint::new(None,&changed).unwrap();
            assert!(fresh.load(home.path(),&changed).is_ok());
        }
    }

}
