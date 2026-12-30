//! Real owner launch uses the existing executable supplied for desktop gateway fixtures.
//! Never replace this with Gateway::start: that would bypass the environment handoff.
use super::*;
use crate::client::{ClientMessage, ClientOptions};
use axum::{
    Router,
    body::to_bytes,
    extract::{Request, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use futures_util::FutureExt;
use mercury_engine::EndpointProtocol;
use std::{panic::AssertUnwindSafe, sync::Mutex};

struct Captured {
    path: String,
    headers: HeaderMap,
    body: Value,
}

type Requests = Arc<Mutex<Vec<Captured>>>;

struct WirePeer {
    base_url: String,
    requests: Requests,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for WirePeer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl WirePeer {
    async fn start() -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}/wire/v1", listener.local_addr().unwrap());
        let requests = Requests::default();
        let app = Router::new().fallback(wire_reply).with_state(requests.clone());
        let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self { base_url, requests, task }
    }
}

async fn wire_reply(State(requests): State<Requests>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let body = to_bytes(body, 1_048_576).await.unwrap();
    let path = parts.uri.path().to_owned();
    requests.lock().unwrap().push(Captured {
        path: path.clone(),
        headers: parts.headers,
        body: serde_json::from_slice(&body).unwrap_or(Value::Null),
    });
    let text = match path.as_str() {
        "/wire/v1/chat/completions" => concat!(
            "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"wire-ok\"},\"finish_reason\":\"stop\"}]}\n\n",
            "data: [DONE]\n\n",
        ),
        "/wire/v1/responses" => concat!(
            "data: {\"type\":\"response.output_text.delta\",\"delta\":\"wire-ok\"}\n\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"output\":[{\"type\":\"message\",\"content\":[{\"type\":\"output_text\",\"text\":\"wire-ok\"}]}]}}\n\n",
        ),
        "/wire/v1/messages" => concat!(
            "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"wire\",\"role\":\"assistant\",\"content\":[]}}\n\n",
            "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
            "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"wire-ok\"}}\n\n",
            "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
            "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"}}\n\n",
            "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
        ),
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    ([(header::CONTENT_TYPE, "text/event-stream")], text).into_response()
}

fn host_executable() -> PathBuf {
    let exe = PathBuf::from(std::env::var_os("MERCURY_TEST_DESKTOP_EXE")
        .expect("set MERCURY_TEST_DESKTOP_EXE to the built native Mercury executable used by desktop owner fixtures"));
    assert!(exe.is_absolute() && exe.is_file(), "the fixture host must be an existing absolute executable path");
    exe
}

// The pre-endpoint_protocol Auto identity, independently encoded; None adds no bytes.
fn legacy_identity(config: &Config, instance: &str) -> String {
    let input = format!("{}\0{}\0{}", instance, config.base_url.trim().trim_end_matches('/'), config.api_key.trim());
    let digest = ring::digest::digest(&ring::digest::SHA256, input.as_bytes());
    digest.as_ref().iter().map(|byte| format!("{byte:02x}")).collect()
}

async fn configure(owner: &OwnerConnection, identity: String) -> Value {
    let mut params = owner.identity();
    params["configuration"] = json!(identity);
    owner.request("rust.configure-provider", params).await.unwrap()
}

async fn native_turn(owner: &OwnerConnection, root: &Path) {
    let client = GatewayClient::new(ClientOptions::default());
    owner.connect(&client).await.unwrap();
    let mut events = client.subscribe();
    let id = client.request("session.create", json!({"source":"gui"})).await.unwrap()["session_id"]
        .as_str().unwrap().to_owned();
    let receipt = client.request("prompt.submit", json!({"session_id":id,"submission_id":"cold-wire","text":"hello"})).await.unwrap();
    let completed = timeout(Duration::from_secs(15), async {
        loop {
            let ClientMessage::Event(event) = events.recv().await.unwrap() else { continue; };
            let event = event.get("params").unwrap_or(&event);
            if event["type"] == "message.complete" { break event.clone(); }
        }
    }).await.unwrap();
    assert_eq!(completed["session_id"], id);
    assert_eq!(completed["admission_id"], receipt["admission_id"]);
    assert_eq!(completed["payload"]["status"], "complete");
    assert_eq!(completed["payload"]["text"], "wire-ok");
    assert_eq!(completed["payload"]["partial"], false);
    assert!(completed["payload"]["error"].is_null());
    timeout(Duration::from_secs(15), async {
        loop {
            let terminal = client.request("prompt.receipt", json!({"session_id":id,
                "admission_id":receipt["admission_id"],"ref":receipt["ref"],"include_result":true})).await.unwrap();
            if terminal["status"] == "terminal" {
                // Normal prompt receipts use the native turn status, unlike
                // producer-result receipts whose outcome is `published`.
                assert_eq!(terminal["outcome"], "complete");
                assert_eq!(terminal["admission_id"], receipt["admission_id"]);
                assert_eq!(terminal["ref"], receipt["ref"]);
                assert!(terminal["execution_generation"].as_u64().is_some_and(|generation| generation > 0));
                assert_eq!(terminal["execution_generation"], completed["execution_generation"]);
                assert_eq!(terminal["authority_epoch"], completed["authority_epoch"]);
                assert_eq!(terminal["result"], completed["payload"], "the terminal event must witness the committed result");
                break;
            }
            sleep(Duration::from_millis(10)).await;
        }
    }).await.unwrap();
    client.close();
    let library = mercury_library::Library::open(root).unwrap();
    let history = mercury_engine::read_history(&library.session(&id).unwrap().directory).unwrap();
    let last = history.turns.last().unwrap();
    assert_eq!(last.status, mercury_engine::Status::Complete);
    assert!(last.entries.iter().any(|entry| matches!(entry,
        mercury_engine::Entry::Assistant { text, .. } if text == "wire-ok")));
}

fn check_wire(peer: &WirePeer, protocol: Option<EndpointProtocol>) {
    let seen = peer.requests.lock().unwrap();
    assert_eq!(seen.len(), 1, "one real model send, with no subscription/catalog probes or retry");
    let request = &seen[0];
    assert_eq!(request.body["model"], "cold-wire-model");
    assert_eq!(request.body["stream"], true);
    assert!(request.headers.get("x-opencode-session").is_none());
    assert!(request.headers.get("chatgpt-account-id").is_none());
    assert!(request.headers.get("originator").is_none());
    match protocol {
        None | Some(EndpointProtocol::ChatCompletions) => {
            assert_eq!(request.path, "/wire/v1/chat/completions");
            assert!(request.body["messages"].is_array());
            assert!(request.body.get("input").is_none());
            assert_eq!(request.headers[header::AUTHORIZATION], "Bearer cold-wire-fixture");
            assert!(request.headers.get("x-api-key").is_none());
        }
        Some(EndpointProtocol::Responses) => {
            assert_eq!(request.path, "/wire/v1/responses");
            assert!(request.body["input"].is_array());
            assert!(request.body.get("messages").is_none());
            assert_eq!(request.headers[header::AUTHORIZATION], "Bearer cold-wire-fixture");
            assert!(request.headers.get("x-api-key").is_none());
        }
        Some(EndpointProtocol::Messages) => {
            assert_eq!(request.path, "/wire/v1/messages");
            assert!(request.body["messages"].is_array());
            assert!(request.body["max_tokens"].is_number());
            assert!(request.body.get("input").is_none());
            assert_eq!(request.headers["x-api-key"], "cold-wire-fixture");
            assert_eq!(request.headers["anthropic-version"], "2023-06-01");
            assert!(request.headers.get(header::AUTHORIZATION).is_none());
        }
    }
}

async fn assert_owner_wire(owner: &OwnerConnection, config: &Config, root: &Path, peer: &WirePeer) {
    assert!(owner.is_native());
    let client = GatewayClient::new(ClientOptions::default());
    owner.connect(&client).await.unwrap();
    let reported = client.request("provider.get", json!({})).await.unwrap();
    assert_eq!(reported["endpoint_protocol"], json!(config.endpoint_protocol));
    assert_eq!(reported["source"], "environment", "no provider.set has seeded a saved gateway record");
    client.close();
    let identity = if config.endpoint_protocol.is_none() {
        let legacy = legacy_identity(config, owner.instance_id());
        assert_eq!(provider_identity(config, owner.instance_id()), legacy);
        legacy
    } else {
        provider_identity(config, owner.instance_id())
    };
    assert_eq!(configure(owner, identity).await["configured"], true);
    assert_eq!(discover(root).await.unwrap().unwrap().instance_id(), owner.instance_id());
    native_turn(owner, root).await;
    check_wire(peer, config.endpoint_protocol);
}

async fn cold_handoff(exe: &Path, protocol: Option<EndpointProtocol>) {
    let peer = WirePeer::start().await;
    let profile = tempfile::tempdir().unwrap();
    let root = profile.path();
    let config = Config {
        base_url: peer.base_url.clone(),
        model: "cold-wire-model".into(),
        api_key: "cold-wire-fixture".into(),
        endpoint_protocol: protocol,
        ..Default::default()
    };
    let mut changed = config.clone();
    changed.endpoint_protocol = if protocol == Some(EndpointProtocol::Responses) {
        Some(EndpointProtocol::Messages)
    } else {
        Some(EndpointProtocol::Responses)
    };
    assert!(discover(root).await.unwrap().is_none(), "this must be a cold local owner");
    // This is the production spawn/environment/--bound-provider-env path, not a copied Command.
    let owner = ensure_with(root, &config, exe).await.unwrap();
    let checked = AssertUnwindSafe(async {
        assert_owner_wire(&owner, &config, root, &peer).await;
        assert_eq!(configure(&owner, provider_identity(&changed, owner.instance_id())).await["stopping"], true,
            "a protocol-only change must not acknowledge the old local owner as configured");
    }).catch_unwind().await;
    owner.stop().await.unwrap();
    assert!(discover(root).await.unwrap().is_none());
    if let Err(panic) = checked { std::panic::resume_unwind(panic); }
    peer.requests.lock().unwrap().clear();
    let replacement = ensure_with(root, &changed, exe).await.unwrap();
    let checked = AssertUnwindSafe(async {
        assert_ne!(replacement.instance_id(), owner.instance_id());
        assert_owner_wire(&replacement, &changed, root, &peer).await;
    }).catch_unwind().await;
    replacement.stop().await.unwrap();
    assert!(discover(root).await.unwrap().is_none());
    if let Err(panic) = checked { std::panic::resume_unwind(panic); }
}

#[tokio::test]
async fn cold_local_owner_handoff_drives_three_native_wires_and_legacy_identity() {
    let exe = host_executable();
    for protocol in [None, Some(EndpointProtocol::ChatCompletions), Some(EndpointProtocol::Responses), Some(EndpointProtocol::Messages)] {
        cold_handoff(&exe, protocol).await;
    }
}
