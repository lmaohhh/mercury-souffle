//! Missing, null and explicit endpoint policy have different update semantics.
use super::*;
use mercury_engine::EndpointProtocol;
use serde::Deserializer;

pub(super) fn deserialize_update<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Option<EndpointProtocol>>, D::Error> {
    Option::<EndpointProtocol>::deserialize(deserializer).map(Some)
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
}
