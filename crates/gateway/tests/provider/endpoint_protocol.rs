//! RPC -> sealed state -> restart -> real native Responses turn.
use super::*;

#[tokio::test]
async fn generic_responses_survives_gateway_restart_and_drives_real_turn() {
    use mercury_gateway::client::ClientMessage;
    let provider = FakeProvider::start().await;
    let dir = TempDir::new().unwrap();
    let gateway = Gateway::start(GatewayConfig::new(dir.path(), provider_config())).await.unwrap();
    let rpc = client();
    rpc.connect_native(&gateway.http_url(), gateway.token()).await.unwrap();
    let saved = rpc.request("provider.set", json!({
        "base_url":format!("http://{}/provider/v1/messages",provider.address),
        "model":"generic-fixture", "api_key":"generic-key", "endpoint_protocol":"responses"
    })).await.unwrap();
    assert_eq!(saved["kind"], "auto");
    assert_eq!(saved["endpoint_protocol"], "responses");
    assert!(!saved.to_string().contains("generic-key"));
    rpc.close();
    gateway.shutdown().await.unwrap();
    let gateway = Gateway::start(GatewayConfig::new(dir.path(), provider_config())).await.unwrap();
    let rpc = client();
    rpc.connect_native(&gateway.http_url(), gateway.token()).await.unwrap();
    assert_eq!(rpc.request("provider.get", json!({})).await.unwrap()["endpoint_protocol"], "responses");
    let mut events = rpc.subscribe();
    let sid = rpc.request("session.create",json!({"source":"gui"})).await.unwrap()["session_id"].as_str().unwrap().to_owned();
    rpc.request("prompt.submit",json!({"session_id":sid,"submission_id":"generic-restarted-turn","text":"Hello"})).await.unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let Ok(ClientMessage::Event(event)) = events.recv().await else { continue; };
            let event = event.get("params").unwrap_or(&event);
            if event["type"] == "message.complete" { break; }
        }
    }).await.unwrap();
    assert_eq!(provider.path.lock().unwrap().as_deref(),Some("/provider/v1/responses"));
    assert_eq!(provider.authorization.lock().unwrap().as_deref(),Some("Bearer generic-key"));
    assert_eq!(provider.model.lock().unwrap().as_deref(),Some("generic-fixture"));
    assert!(provider.session.lock().unwrap().is_none(), "generic wire is not a vendor route");
    rpc.close();
    gateway.shutdown().await.unwrap();
}
