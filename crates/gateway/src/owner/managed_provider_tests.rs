//! Real same-user native control requests, not a replacement provider validator.
use super::*;
use crate::{Gateway, GatewayConfig, RunningGateway, client::ClientOptions};
use mercury_engine::credentials::EndpointStore;

fn managed() -> Config {
    let mut options = CliproxyApiOptions::default();
    options.management_api_key = "managed-admin-fixture".into();
    options.groups.insert("native".into(), mercury_engine::cliproxyapi::GroupOverride {
        api_mode: Some(mercury_engine::cliproxyapi::Wire::CodexResponses),
        ..Default::default()
    });
    Config {
        base_url: "http://127.0.0.1:2/v1".into(), model: "managed-model".into(),
        api_key: "managed-client-fixture".into(), kind: ProviderKind::CliProxyApi,
        cliproxyapi: Some(Arc::new(options)), ..Default::default()
    }
}

type ControlTask = tokio::task::JoinHandle<anyhow::Result<()>>;

async fn native_gateway(root: &Path, config: Config) -> (RunningGateway, ControlTask) {
    let lock = super::super::try_profile_lock(root).unwrap().unwrap();
    let profile = super::super::profile_id(root).unwrap();
    let gateway = Gateway::start_profile(GatewayConfig::new(root, config), profile, "default".into(), lock)
        .await.unwrap();
    // Gateway::start alone has no private control service. Use the same authenticated
    // listener as GatewayHost, with the runtime's actual canonical profile identity.
    let control = super::super::hosted_control(root.to_owned(), gateway.shared.clone()).unwrap();
    (gateway, tokio::spawn(control))
}

async fn shutdown_native(gateway: RunningGateway, control: ControlTask) {
    // The control future retains Shared and its profile lock. Release and join that
    // exact owned task before waiting for gateway shutdown or starting its replacement.
    control.abort();
    assert!(control.await.unwrap_err().is_cancelled());
    gateway.shutdown().await.unwrap();
}

async fn fixture() -> (tempfile::TempDir, RunningGateway, OwnerConnection, GatewayClient, ControlTask) {
    let directory = tempfile::tempdir().unwrap();
    let config = Config {
        base_url: "http://127.0.0.1:1/v1".into(), model: "generic-model".into(),
        api_key: "generic-fixture".into(), ..Default::default()
    };
    let (gateway, control) = native_gateway(directory.path(), config).await;
    let owner = discover(directory.path()).await.unwrap().unwrap();
    assert_eq!(owner.instance_id(), gateway.shared.instance_id);
    assert_eq!(owner.profile, gateway.shared.profile_id);
    let client = GatewayClient::new(ClientOptions::default());
    owner.connect(&client).await.unwrap();
    client.request("provider.set", json!({"base_url":"http://127.0.0.1:1/v1",
        "model":"generic-model","api_key":"generic-fixture","endpoint_protocol":"messages"})).await.unwrap();
    assert_eq!(client.request("provider.get", json!({})).await.unwrap()["source"], "profile");
    (directory, gateway, owner, client, control)
}

fn active_bytes(root: &Path) -> Vec<u8> {
    fs::read(root.join("providers/endpoints.json")).unwrap()
}

async fn assert_busy(root: &Path, gateway: &RunningGateway, original: &[u8]) {
    let error = apply_managed_provider(root, &managed()).await.unwrap_err();
    assert!(error.to_string().contains("provider_busy"), "must reach the native admission fence: {error}");
    assert_eq!(active_bytes(root), original);
    assert_eq!(gateway.shared.provider().kind, ProviderKind::Auto);
    assert!(!gateway.shared.shutdown.is_cancelled());
}

#[tokio::test]
async fn native_managed_apply_replaces_generic_active_and_preserves_key_clear_on_restart() {
    let (directory, gateway, owner, client, control) = fixture().await;
    let root = directory.path();
    let summary = gateway.shared.library.create_session(None, None).unwrap();
    let session = gateway.shared.session(&summary.id).await.unwrap();
    crate::lock(&session.settings).generation_options.temperature = Some(0.3);
    let desired = managed();
    let applied = apply_managed_provider(root, &desired).await.unwrap();
    assert_eq!(applied.instance_id(), owner.instance_id(), "typed apply does not restart the old ACTIVE");
    assert!(gateway.shared.provider() == desired);
    assert!(crate::lock(&session.config).clone() == desired);
    assert_eq!(crate::lock(&session.settings).generation_options.temperature, Some(0.3));
    let vault = EndpointStore::open(&root.join("providers")).unwrap();
    assert!(vault.config("active").unwrap() == desired);
    let reported = client.request("provider.get", json!({})).await.unwrap();
    assert_eq!(reported["kind"], "cliproxyapi");
    assert_eq!(reported["endpoint_protocol"], Value::Null);
    assert_eq!(reported["source"], "profile");
    assert!(!reported.to_string().contains("fixture"));
    let matched = ensure_configured(root, &desired).await.unwrap();
    assert_eq!(matched.instance_id(), owner.instance_id());

    client.request("model.disconnect", json!({"slug":"current"})).await.unwrap();
    let mut cleared = desired.clone();
    cleared.api_key.clear();
    // An explicitly empty managed Save does not retain either previous key.
    apply_managed_provider(root, &cleared).await.unwrap();
    assert!(vault.config("active").unwrap().api_key.is_empty());
    let before = active_bytes(root);
    // Ordinary stale synchronization remains digest-only and cannot restore it.
    let mut stale = owner.identity();
    stale["configuration"] = json!(provider_identity(&desired, owner.instance_id()));
    assert_eq!(owner.request("rust.configure-provider", stale).await.unwrap()["stopping"], true);
    assert_eq!(active_bytes(root), before);
    drop(session);
    client.close();
    shutdown_native(gateway, control).await;

    let (restarted, control) = native_gateway(root, desired).await;
    assert!(restarted.shared.provider() == cleared, "saved empty key wins over the stale fallback");
    let current = ensure_configured(root, &cleared).await.unwrap();
    assert_ne!(current.instance_id(), owner.instance_id());
    assert!(vault.config("active").unwrap().api_key.is_empty());
    shutdown_native(restarted, control).await;
}

#[tokio::test]
async fn native_managed_apply_rejects_foreign_owner_invalid_settings_and_remote_authority() {
    let (directory, gateway, owner, client, control) = fixture().await;
    let before = active_bytes(directory.path());
    let desired = managed();
    for field in ["profile_id", "instance_id", "configuration"] {
        let mut wrong = parameters(&owner, &desired);
        wrong[field] = json!("another-owner");
        assert!(owner.request("rust.apply-managed-provider", wrong).await.is_err());
    }
    for (field, value) in [("kind", json!("auto")), ("endpoint_protocol", json!("responses"))] {
        let mut wrong = parameters(&owner, &desired);
        wrong[field] = value;
        assert!(owner.request("rust.apply-managed-provider", wrong).await.is_err());
    }
    let mut invalid = desired.clone();
    Arc::make_mut(invalid.cliproxyapi.as_mut().unwrap()).management_api_key.clone_from(&invalid.api_key);
    let error = owner.request("rust.apply-managed-provider", parameters(&owner, &invalid)).await.unwrap_err();
    assert!(error.to_string().contains("separate CLIProxyAPI management key"));
    assert!(client.request("rust.apply-managed-provider", parameters(&owner, &desired)).await.is_err());
    let generic = client.request("provider.set", json!({"kind":"cliproxyapi",
        "base_url":desired.base_url,"model":desired.model,"api_key":desired.api_key})).await.unwrap_err();
    assert!(generic.to_string().contains("cannot be configured remotely"));
    assert_eq!(active_bytes(directory.path()), before);
    assert!(!gateway.shared.shutdown.is_cancelled());
    client.close();
    shutdown_native(gateway, control).await;
}

#[tokio::test]
async fn native_managed_apply_keeps_loaded_stored_receipt_queue_and_drain_fences() {
    let (directory, gateway, owner, client, control) = fixture().await;
    let root = directory.path();
    let before = active_bytes(root);
    let loaded = gateway.shared.library.create_session(None, None).unwrap();
    let session = gateway.shared.session(&loaded.id).await.unwrap();
    crate::lock(&session.view).running = true;
    assert_busy(root, &gateway, &before).await;
    crate::lock(&session.view).running = false;
    // Untitled creation reuses the loaded zero-turn chat; name this stored-only fixture.
    let parked = gateway.shared.library.create_session(None, Some("Parked managed work")).unwrap();
    assert_ne!(parked.id, loaded.id);
    assert!(!gateway.shared.sessions.lock().await.contains_key(&parked.id));
    for status in ["queued", "terminal"] {
        let (writer, _) = mercury_engine::ConversationWriter::open(&parked.directory).unwrap();
        writer.commit(None, &json!({"version":1,"generation":1,"receipts":[{
            "id":"managed-parked","input_id":null,"text":"later","attachments":[],
            "model":"generic-model","options":{},"sequence":0,"generation":0,"status":status,
            "outcome":null,"result":null,"turn_index":null,"admitted_ns":1
        }]})).unwrap();
        drop(writer);
        if status == "queued" { assert_busy(root, &gateway, &before).await; }
        assert!(!gateway.shared.sessions.lock().await.contains_key(&parked.id));
    }
    let queue = parked.directory.join("queued-prompts.json");
    for queued in [json!({"entries":[{"id":1,"text":"later","attachments":[]}],"in_flight":null}),
        json!({"entries":[],"in_flight":{"id":1,"text":"later","attachments":[]}})] {
        fs::write(&queue, serde_json::to_vec(&queued).unwrap()).unwrap();
        assert_busy(root, &gateway, &before).await;
        assert!(!gateway.shared.sessions.lock().await.contains_key(&parked.id));
    }
    fs::write(&queue, br#"{"entries":[],"in_flight":null}"#).unwrap();
    // The same candidate reaches a successful native commit after work settles.
    apply_managed_provider(root, &managed()).await.unwrap();
    assert_eq!(gateway.shared.provider().kind, ProviderKind::CliProxyApi);
    assert!(!gateway.shared.sessions.lock().await.contains_key(&parked.id));
    let after = active_bytes(root);
    gateway.shared.fence_admission();
    let error = owner.request("rust.apply-managed-provider", parameters(&owner, &managed())).await.unwrap_err();
    assert!(error.to_string().contains("owner_draining"));
    assert_eq!(active_bytes(root), after);
    drop(session);
    client.close();
    shutdown_native(gateway, control).await;
}

#[tokio::test]
async fn native_matching_managed_identity_keeps_owner_only_route_metadata() {
    let directory = tempfile::tempdir().unwrap();
    let mut config = managed();
    let options = Arc::make_mut(config.cliproxyapi.as_mut().unwrap());
    options.imported = Some(mercury_engine::cliproxyapi::ImportedProfile {
        billing_key_env: Some("MERCURY_NATIVE_FIXTURE_MISSING_BILLING".into()),
        ..Default::default()
    });
    options.billing = Some(mercury_engine::cliproxyapi::BillingGateway {
        base_url: "http://127.0.0.1:3/v1".into(), api_key: String::new()
    });
    config.validate().unwrap();
    let (gateway, control) = native_gateway(directory.path(), config.clone()).await;
    let owner = discover(directory.path()).await.unwrap().unwrap();
    assert_eq!(owner.profile, gateway.shared.profile_id);
    let before = fs::read(directory.path().join("providers/endpoints.json")).ok();
    let applied = apply_managed_provider(directory.path(), &config).await.unwrap();
    assert_eq!(applied.instance_id(), owner.instance_id());
    assert!(gateway.shared.provider() == config, "matching identity must keep non-serialized imported route authority");
    assert_eq!(fs::read(directory.path().join("providers/endpoints.json")).ok(), before);
    shutdown_native(gateway, control).await;
}
