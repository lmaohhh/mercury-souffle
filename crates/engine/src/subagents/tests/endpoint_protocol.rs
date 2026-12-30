//! A named saved endpoint is resolved again before a real child's saved step may run.
use super::*;
use crate::{EndpointProtocol, credentials::EndpointStore};
use axum::{http::StatusCode, response::IntoResponse, routing::get};

struct SavedRoute {
    server: Server,
    parent: Config,
    child: Config,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for SavedRoute {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl SavedRoute {
    async fn start(protocol: Option<EndpointProtocol>) -> Self {
        let server = Server::default();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let app = Router::new()
            .route("/parent/v1/chat/completions", post(named_parent))
            .route("/child/v1/models", get(child_catalog))
            .route("/child/v1/chat/completions", post(respond))
            .route("/child/v1/responses", post(unexpected_child))
            .route("/child/v1/messages", post(unexpected_child))
            .with_state(server.clone());
        let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let parent = Config {
            base_url: format!("{origin}/parent/v1"),
            model: "local-model".into(),
            ..Default::default()
        };
        let child = Config {
            base_url: format!("{origin}/child/v1"),
            api_key: "saved-child-fixture".into(),
            endpoint_protocol: protocol,
            ..parent.clone()
        };
        Self { server, parent, child, task }
    }
}

async fn named_parent(State(server): State<Server>, Json(body): Json<Value>) -> axum::response::Response {
    let last = body["messages"].as_array().unwrap().last().unwrap();
    if last["content"] != "start saved endpoint" {
        return respond(State(server), Json(body)).await.into_response();
    }
    let mut choice = tool("spawn-saved", "delegate_task", json!({
        "background":true,
        "tasks":[{"route":"saved", "goal":"report the evidence", "context":"original owner"}]
    }));
    choice["index"] = json!(0);
    Sse::new(futures_util::stream::iter([
        Ok::<_, Infallible>(Packet::default().data(json!({"choices":[choice]}).to_string())),
        Ok(Packet::default().data("[DONE]")),
    ])).into_response()
}

async fn child_catalog() -> Json<Value> {
    Json(json!({"data":[{"id":"local-model", "object":"model"}]}))
}

async fn unexpected_child(State(server): State<Server>, Json(body): Json<Value>) -> StatusCode {
    server.seen.lock().unwrap().push(body);
    StatusCode::BAD_REQUEST
}

fn save_route(root: &Path, config: &Config) -> EndpointStore {
    let providers = root.join("providers");
    fs::create_dir_all(&providers).unwrap();
    fs::write(providers.join(".sealed-in-tests"), []).unwrap();
    let store = EndpointStore::open(&providers).unwrap();
    store.save(Some("saved"), "Saved child", config).unwrap();
    fs::write(root.join("agent-settings.json"), json!({
        "delegation":{
            "routes":{"saved":{"provider":"endpoint:saved", "model":"local-model"}},
            "roles":{"default":{
                "routes":["saved"], "allow_background":true,
                "terminal_tools":false, "mcp_tools":false, "memory_tool":false
            }}
        }
    }).to_string()).unwrap();
    store
}

async fn checkpoint(route: &SavedRoute, parent: &Path, folder: &Path, root: &Path) -> Progress {
    let mut owner = Session::open_for_profile(parent, Some(folder), root).unwrap();
    let controls = owner.delegation_controls();
    turn(&mut owner, &route.parent, "start saved endpoint").await;
    timeout(Duration::from_secs(10), route.server.committed.notified()).await
        .expect("the named endpoint must receive the committed read result");
    controls.interrupt_all();
    timeout(Duration::from_secs(10), controls.wait_idle()).await.unwrap();
    let rows = controls.list(None);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].route, "saved");
    assert_eq!(rows[0].status, "interrupted");
    assert_eq!(rows[0].tool_count, 1);
    assert_eq!(route.server.seen.lock().unwrap().len(), 2);
    rows[0].clone()
}

async fn continue_saved(route: &SavedRoute, parent: &Path, folder: &Path, root: &Path, id: &str) -> Progress {
    let mut owner = Session::open_for_profile(parent, Some(folder), root).unwrap();
    let controls = owner.delegation_controls();
    turn(&mut owner, &route.parent, &format!("continue {id}")).await;
    timeout(Duration::from_secs(10), controls.wait_idle()).await.unwrap();
    let rows = controls.list(None);
    assert_eq!(rows.len(), 1, "continuation never creates a replacement child");
    rows[0].clone()
}

// The pre-endpoint-protocol recovery encoding, kept independent of child_scope.
// The real checkpoint above supplies owner identities; no saved digest is replaced for the test.
fn legacy_child_scope(root: &Path, parent: &Path, folder: &Path, row: &Progress, config: &Config) -> [u8; 32] {
    let current = ProfileSettings::load(root).unwrap();
    let role = current.delegation.roles.get("default").unwrap();
    assert!(!role.allow_profile_fallbacks);
    let fallbacks: Option<Vec<crate::fallback::FallbackProvider>> = None;
    let grant = (
        &row.role, role, &row.route, current.delegation.routes.get("saved"),
        &current.provider_routing, fallbacks, &current.approval_mode,
        current.file_tools, current.terminal_tools, current.memory_tool, current.mcp_tools,
        current.max_turns,
    );
    let options = GenerationOptions::default();
    let wire: Option<crate::cliproxyapi::Wire> = None;
    let provider = (
        &config.base_url, &config.model, config.kind, wire,
        &options.api_protocol, &options.api_base_url, &options.provider_group,
        options.zdr, config.commandcode_env_zdr,
    );
    let owner = (
        &row.id, &row.goal, folder_identity(root).unwrap(), folder_identity(parent).unwrap(),
        folder_identity(folder).unwrap(), folder_identity(&row.session_dir).unwrap(),
    );
    let mut hash = ring::digest::Context::new(&ring::digest::SHA256);
    hash.update(&serde_json::to_vec(&(owner, grant, provider)).unwrap());
    let credential = config.api_key.as_bytes();
    hash.update(&(credential.len() as u64).to_be_bytes());
    hash.update(credential);
    hash.finish().as_ref().try_into().unwrap()
}

async fn saved_endpoint_continuation(protocol: Option<EndpointProtocol>, changed: EndpointProtocol) {
    let route = SavedRoute::start(protocol).await;
    let profile = tempfile::tempdir().unwrap();
    let root = profile.path();
    let store = save_route(root, &route.child);
    let folder = root.join("worktree");
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("evidence.txt"), "original-evidence").unwrap();
    let parent = root.join("sessions/owner");
    let original = checkpoint(&route, &parent, &folder, root).await;
    let history = crate::read_history(&original.session_dir).unwrap();
    assert_eq!(history.turns.len(), 1);
    assert_eq!(history.turns[0].status, Status::Interrupted);
    if protocol.is_none() {
        assert_eq!(original.recovery.as_ref().unwrap().scope,
            legacy_child_scope(root, &parent, &folder, &original, &route.child),
            "None must retain the pre-field recovery identity, not merely match a new checkpoint to itself");
        let document: Value = serde_json::from_slice(&fs::read(root.join("providers/endpoints.json")).unwrap()).unwrap();
        assert!(document["endpoints"][0].get("endpoint_protocol").is_none(), "legacy absence is not rewritten to an explicit wire");
    }
    let mut other = route.child.clone();
    other.endpoint_protocol = Some(changed);
    store.save(Some("saved"), "Saved child", &other).unwrap();
    let rejected = continue_saved(&route, &parent, &folder, root, &original.id).await;
    assert_eq!(rejected.status, "interrupted");
    assert_eq!(rejected.summary.as_deref(), Some("Restore the original parent, workspace, provider and role before continuing this child"));
    assert_eq!(outcome(&rejected)["recovered"], false);
    assert_eq!(outcome(&rejected)["resume_attempts"], 1);
    assert_eq!(route.server.seen.lock().unwrap().len(), 2, "changed protocol is refused before any child inference POST");
    assert_eq!(crate::read_history(&original.session_dir).unwrap(), history);
    assert_eq!(store.config("saved").unwrap().endpoint_protocol, Some(changed), "refusal must not silently rewrite the endpoint");

    // Reopen again after saving the original protocol. No recovery digest or ledger is patched.
    store.save(Some("saved"), "Saved child", &route.child).unwrap();
    fs::write(folder.join("evidence.txt"), "replacement-evidence").unwrap();
    let recovered = continue_saved(&route, &parent, &folder, root, &original.id).await;
    assert_eq!(recovered.status, "completed");
    assert_eq!(recovered.id, original.id);
    assert_eq!(recovered.delegation_id, original.delegation_id);
    assert_eq!(recovered.session_dir, original.session_dir);
    assert_eq!(recovered.started_at, original.started_at);
    assert_eq!(recovered.tool_count, 1);
    assert_eq!(recovered.summary.as_deref(), Some("Recovered from the saved step"));
    assert_eq!(outcome(&recovered)["recovered"], true);
    assert_eq!(outcome(&recovered)["resume_attempts"], 2);
    let saved = crate::read_history(&original.session_dir).unwrap();
    assert_eq!(saved.turns.len(), 2);
    assert_eq!(saved.turns[0], history.turns[0]);
    assert_eq!(saved.turns[1].status, Status::Complete);
    let again = continue_saved(&route, &parent, &folder, root, &original.id).await;
    assert_eq!(again, recovered, "a completed child cannot be replayed");
    let seen = route.server.seen.lock().unwrap();
    assert_eq!(seen.len(), 3, "only one continuation request reaches the saved endpoint");
    let request = seen[2].to_string();
    assert!(request.contains("original-evidence"));
    assert!(request.contains("original owner"));
    assert!(!request.contains("replacement-evidence"));
}

#[tokio::test]
async fn changed_saved_endpoint_protocol_refuses_child_then_original_protocol_recovers() {
    saved_endpoint_continuation(Some(EndpointProtocol::ChatCompletions), EndpointProtocol::Responses).await;
}

#[tokio::test]
async fn legacy_absent_saved_endpoint_protocol_recovers_but_explicit_same_wire_does_not_rebind() {
    saved_endpoint_continuation(None, EndpointProtocol::ChatCompletions).await;
}
