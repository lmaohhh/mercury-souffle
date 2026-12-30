//! Native public guard receipts use actual HTTP/MCP effects, not advertised tool.start events.
use super::*;
use mercury_engine::settings::ProfileSettings;
use std::path::Path;

#[derive(Default)]
struct GuardPeerState {
    effects: AtomicUsize,
    output_requests: AtomicUsize,
    tool_requests: AtomicUsize,
    pause_third: AtomicBool,
    reuse_ids: AtomicBool,
    release: Notify,
}

struct GuardPeer {
    address: SocketAddr,
    state: Arc<GuardPeerState>,
    task: JoinHandle<()>,
}
impl Drop for GuardPeer {
    fn drop(&mut self) { self.task.abort(); }
}
impl GuardPeer {
    async fn start() -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let address = listener.local_addr().unwrap();
        let state = Arc::new(GuardPeerState::default());
        let task_state = state.clone();
        let task = tokio::spawn(async move {
            axum::serve(listener, Router::new()
                .route("/v1/chat/completions", post(guard_model))
                .route("/mcp", post(guard_mcp))
                .with_state(task_state)).await.unwrap();
        });
        Self { address, state, task }
    }
    async fn gateway(&self, root: &Path) -> RunningGateway {
        let mcp = format!("http://{}/mcp", self.address);
        mercury_engine::connector::save(root, &mcp, "", false).unwrap();
        ProfileSettings::update(root, json!({"approval_mode":"off", "memory_provider":"off",
            "compression":{"enabled":false}}).as_object().unwrap()).unwrap();
        Gateway::start(GatewayConfig::new(root, Config {
            base_url: format!("http://{}/v1", self.address),
            model: "guard-public-fixture".into(), ..Default::default()
        })).await.unwrap()
    }
}

fn guard_call(id: &str, name: &str, args: Value) -> Value {
    json!({"index":0,"id":id,"type":"function","function":{"name":name,"arguments":args.to_string()}})
}
fn guard_stream(delta: Value, reason: &str) -> Response {
    let value = json!({"choices":[{"index":0,"delta":delta,"finish_reason":reason}]});
    ([(header::CONTENT_TYPE, "text/event-stream")],
        format!("data: {value}\n\ndata: [DONE]\n\n")).into_response()
}
fn repeated_public_output() -> String {
    let prefix = (0..180).map(|i| format!("Useful distinct observation {i:04}: this earlier work remains available.\n")).collect::<String>();
    let unit = (0..80).map(|i| format!("recurring-unit-{i:03} ")).collect::<String>();
    format!("{prefix}{}", format!("{unit}\n").repeat(120))
}
async fn guard_model(State(state): State<Arc<GuardPeerState>>, Json(request): Json<Value>) -> Response {
    let messages = request["messages"].as_array().unwrap();
    let prompt = messages.iter().rev().find(|m| m["role"] == "user")
        .map(|m| m["content"].to_string()).unwrap_or_default();
    if prompt.contains("guard-output") {
        state.output_requests.fetch_add(1, Ordering::SeqCst);
        return guard_stream(json!({"content":repeated_public_output()}), "stop");
    }
    if !prompt.contains("guard-tools") {
        return guard_stream(json!({"content":"Ordinary retained reply."}), "stop");
    }
    state.tool_requests.fetch_add(1, Ordering::SeqCst);
    let failures = messages.iter().filter(|m| m["role"] == "tool"
        && m["tool_call_id"].as_str().is_some_and(|id| id.starts_with("guard-failure-") || id == "guard-reused")).count();
    if failures == 2 && state.pause_third.swap(false, Ordering::SeqCst) {
        state.release.notified().await;
    }
    if failures < 6 {
        let id = if state.reuse_ids.load(Ordering::SeqCst) {"guard-reused".to_owned()} else {format!("guard-failure-{failures}")};
        return guard_stream(json!({"tool_calls":[guard_call(&id,"mcp__failure",json!({"same":1}))]}), "tool_calls");
    }
    if !messages.iter().any(|m| m["tool_call_id"] == "guard-progress") {
        return guard_stream(json!({"tool_calls":[guard_call("guard-progress", "write_file",
            json!({"path":"guard-progress.txt","content":"landed after refusal"}))]}), "tool_calls");
    }
    guard_stream(json!({"content":"Changed approach retained."}), "stop")
}
async fn guard_mcp(State(state): State<Arc<GuardPeerState>>, Json(message): Json<Value>) -> Response {
    let Some(id) = message.get("id") else { return StatusCode::ACCEPTED.into_response(); };
    let result = match message["method"].as_str() {
        Some("initialize") => json!({"protocolVersion":"2025-06-18","capabilities":{"tools":{}}}),
        Some("tools/list") => json!({"tools":[{"name":"failure","description":"Authored failure with a physical effect counter",
            "inputSchema":{"type":"object","properties":{"same":{"type":"integer"}}}}]}),
        Some("tools/call") => {
            assert_eq!(message["params"]["name"], "failure");
            assert_eq!(message["params"]["arguments"], json!({"same":1}));
            state.effects.fetch_add(1, Ordering::SeqCst);
            json!({"isError":true,"content":[{"type":"text","text":"authored native failure"}]})
        }
        _ => json!({}),
    };
    Json(json!({"jsonrpc":"2.0","id":id,"result":result})).into_response()
}
async fn create_guard_session(client: &mut Client, workspace: &Path, title: &str) -> String {
    client.ok("session.create", json!({"title":title,"cwd":workspace,"model":"guard-public-fixture"}))
        .await["session_id"].as_str().unwrap().to_owned()
}
async fn submit_guard(client: &mut Client, sid: &str, submission: &str, text: &str) -> Value {
    client.ok("prompt.submit", json!({"session_id":sid,"submission_id":submission,"text":text})).await
}
fn assert_guard_identity(event: &Value, sid: &str, admission: &Value) {
    assert_eq!(event["session_id"], sid);
    assert_eq!(event["admission_id"], admission["admission_id"]);
    assert!(event["execution_generation"].as_u64().unwrap() > 0);
    assert!(event["seq"].as_u64().unwrap() > 0);
}
// Native history stores result text, including entry-owned guard notices. The
// gateway parses only whole JSON documents; annotated bodies use its string arm.
fn native_tool_result(event: &Value, receipts: &[Value], entry_index: usize) -> Value {
    let payload = &event["payload"];
    let text = payload["result_text"].as_str().expect("native tool result text");
    let mut values = serde_json::Deserializer::from_str(text).into_iter::<Value>();
    let body = values.next().expect("fixture JSON body").expect("valid fixture JSON body");
    let notices: String = receipts.iter()
        .filter(|receipt| receipt["entry_index"].as_u64() == Some(entry_index as u64)
            && receipt["tool_call_id"] == payload["tool_id"])
        .map(|receipt| format!("\n[Mercury guard: {}]", receipt["message"].as_str().expect("guard message")))
        .collect();
    assert_eq!(&text[values.byte_offset()..], notices, "only the owning entry's notices follow the JSON body");
    if notices.is_empty() {
        assert_eq!(payload["result"], body, "unannotated native JSON stays structured");
    } else {
        assert_eq!(payload["result"], text, "annotated results preserve the entire native string");
    }
    body
}
fn assert_refusal(events: &[Value], sid: &str, admission: &Value, terminal: &Value) {
    let refused = events.iter().find(|e| e["type"] == "tool.complete"
        && e["payload"]["tool_id"] == "guard-failure-5").expect("sixth advertised call gets a result");
    assert_guard_identity(refused, sid, admission);
    assert_eq!(refused["payload"]["approved"], false);
    let receipts = terminal["payload"]["guard_receipts"].as_array().unwrap();
    let receipt = receipts.iter().find(|receipt| receipt["action"] == "refuse_action"
        && receipt["tool_call_id"] == "guard-failure-5").expect("terminal refusal receipt");
    let body = native_tool_result(refused, receipts, receipt["entry_index"].as_u64().unwrap() as usize);
    assert_eq!(body["code"], "tool_loop_refused");
    assert_eq!(body["status"], "refused");
    assert_eq!(body["guardrail_refusal"], true);
    assert_eq!(body["retryable"], false);
    assert_eq!(&body["guard"], receipt);
    assert!(events.iter().any(|e| e["type"] == "message.warning"
        && e["payload"]["guard"]["code"] == "exact_failure"
        && e["payload"]["guard"]["observed"] == 2));
}

#[tokio::test]
async fn reused_tool_ids_keep_each_reply_lifecycle_refusal_and_replay_once() {
    let peer=GuardPeer::start().await;peer.state.reuse_ids.store(true,Ordering::SeqCst);
    let root=TempDir::new().unwrap();let workspace=TempDir::new().unwrap();
    let gateway=peer.gateway(root.path()).await;let mut client=Client::native(&gateway).await;
    let sid=create_guard_session(&mut client,workspace.path(),"Reply-local tool IDs").await;
    let admission=submit_guard(&mut client,&sid,"reused-tool-identities","guard-tools").await;
    let terminal=client.event("message.complete").await;
    assert_eq!(terminal["payload"]["status"],"complete");
    let lifecycles:Vec<_>=client.events.iter().filter(|event|matches!(event["type"].as_str(),Some("tool.start"|"tool.complete"))&&event["payload"]["tool_id"]=="guard-reused").cloned().collect();
    assert_eq!(lifecycles.len(),12,"six reply-local calls each advertise and complete, despite identical wire IDs");
    assert!(lifecycles.windows(2).all(|pair| pair[0]["seq"].as_u64().unwrap() < pair[1]["seq"].as_u64().unwrap()));
    let history=client.ok("session.history",json!({"session_id":sid})).await;
    let library=mercury_library::Library::open(root.path()).unwrap();
    let raw=saved_json(&library.session_dir(&sid).unwrap());
    assert_eq!(raw["turns"].as_array().unwrap().len(),1);
    let turn=&raw["turns"][0];
    assert_eq!(turn["guard_receipts"],terminal["payload"]["guard_receipts"]);
    let receipts=terminal["payload"]["guard_receipts"].as_array().unwrap();
    let entries=turn["entries"].as_array().unwrap();
    let advertised:Vec<_>=entries.iter().enumerate().filter(|(_,entry)|entry["role"]=="assistant"
        && entry["calls"][0]["id"]=="guard-reused").map(|(index,_)|index).collect();
    let saved_results:Vec<_>=entries.iter().filter(|entry|entry["role"]=="tool"&&entry["id"]=="guard-reused").collect();
    let rows:Vec<_>=history["messages"].as_array().unwrap().iter()
        .filter(|row|row["role"]=="tool"&&row["tool_call_id"]=="guard-reused").collect();
    assert_eq!(advertised.len(),6);assert_eq!(saved_results.len(),6);assert_eq!(rows.len(),6);
    for (slot,pair) in lifecycles.chunks_exact(2).enumerate() {
        assert_eq!(pair[0]["type"],"tool.start");assert_eq!(pair[1]["type"],"tool.complete");
        assert_guard_identity(&pair[0],&sid,&admission);assert_guard_identity(&pair[1],&sid,&admission);
        assert_eq!(pair[1]["payload"]["approved"],slot<5);
        assert_eq!(entries[advertised[slot]]["calls"].as_array().unwrap().len(),1,"one slot in each authored reply");
        assert_eq!(pair[1]["payload"]["result_text"],saved_results[slot]["result"]);
        assert_eq!(pair[1]["payload"]["result_text"],rows[slot]["content"]);
        assert_eq!(pair[1]["payload"]["approved"],saved_results[slot]["approved"]);
        let body=native_tool_result(&pair[1],receipts,advertised[slot]);
        if slot==5 {
            assert_eq!(body["code"],"tool_loop_refused");
            assert_eq!(body["retryable"],false);
            assert_eq!(body["guard"]["entry_index"],advertised[slot]);
            assert_eq!(body["guard"]["tool_call_id"],"guard-reused");
        } else {assert_eq!(body["isError"],true);}
    }
    assert_eq!(peer.state.effects.load(Ordering::SeqCst),5);assert_eq!(peer.state.tool_requests.load(Ordering::SeqCst),8);
    let replay=client.ok("session.events.since",json!({"session_id":sid,"last_seen":0,"replay_epoch":terminal["replay_epoch"]})).await;
    let replayed:Vec<_>=replay["events"].as_array().unwrap().iter().filter(|event|matches!(event["type"].as_str(),Some("tool.start"|"tool.complete"))&&event["payload"]["tool_id"]=="guard-reused").cloned().collect();
    assert_eq!(replayed,lifecycles,"snapshot repetition cannot duplicate or discard a later same-ID result");
    client.socket.close(None).await.unwrap();gateway.shutdown().await.unwrap();
    let gateway=peer.gateway(root.path()).await;let mut reopened=Client::native(&gateway).await;
    let restored=reopened.ok("session.resume",json!({"session_id":sid})).await;
    assert_eq!(restored["messages"],history["messages"]);
    let receipt=reopened.ok("prompt.receipt",json!({"session_id":sid,"admission_id":admission["admission_id"],"include_result":true})).await;
    assert_eq!(receipt["result"]["guard_receipts"],terminal["payload"]["guard_receipts"]);
    assert_eq!(peer.state.effects.load(Ordering::SeqCst),5);
    reopened.socket.close(None).await.unwrap();gateway.shutdown().await.unwrap();
}

#[tokio::test]
async fn warning_refusal_and_output_error_reach_native_receipts() {
    let peer = GuardPeer::start().await;
    let root = TempDir::new().unwrap();
    let workspace = TempDir::new().unwrap();
    let gateway = peer.gateway(root.path()).await;
    let mut client = Client::native(&gateway).await;
    let sid = create_guard_session(&mut client, workspace.path(), "Guard receipts").await;
    let admission = submit_guard(&mut client, &sid, "public-tools", "guard-tools").await;
    let complete = client.event("message.complete").await;
    assert_guard_identity(&complete, &sid, &admission);
    assert_eq!(complete["payload"]["status"], "complete");
    assert_eq!(peer.state.effects.load(Ordering::SeqCst), 5, "count physical MCP calls, not tool.start");
    assert_refusal(&client.events, &sid, &admission, &complete);
    assert!(complete["payload"]["guard_receipts"].as_array().unwrap().iter()
        .any(|r| r["action"] == "refuse_action" && r["tool_call_id"] == "guard-failure-5"));
    assert_eq!(std::fs::read_to_string(workspace.path().join("guard-progress.txt")).unwrap(), "landed after refusal");
    let before = client.ok("session.history", json!({"session_id":sid})).await;
    let output_admission = submit_guard(&mut client, &sid, "public-output", "guard-output").await;
    let stopped = client.event("message.complete").await;
    assert_guard_identity(&stopped, &sid, &output_admission);
    assert_eq!(stopped["payload"]["status"], "error");
    assert_eq!(stopped["payload"]["partial"], true);
    assert_eq!(stopped["payload"]["retryable"], false);
    assert_eq!(stopped["payload"]["code"], "output_repetition");
    assert_eq!(stopped["payload"]["guard_output"]["action"], "stop_output");
    let visible = stopped["payload"]["text"].as_str().unwrap();
    assert!(visible.contains("Useful distinct observation 0000"));
    assert!(visible.contains(mercury_engine::loop_guard::OUTPUT_NOTICE));
    assert_eq!(peer.state.output_requests.load(Ordering::SeqCst), 1, "no fallback/retry request");
    let after = client.ok("session.history", json!({"session_id":sid})).await;
    let prior_rows = before["messages"].as_array().unwrap();
    assert_eq!(&after["messages"].as_array().unwrap()[..prior_rows.len()], prior_rows);
    assert_eq!(after["messages"].as_array().unwrap().last().unwrap()["text"], visible);
    let receipt = client.ok("prompt.receipt", json!({"session_id":sid,
        "admission_id":output_admission["admission_id"],"include_result":true})).await;
    assert_eq!(receipt["result"]["guard_output"], stopped["payload"]["guard_output"]);
    let library = mercury_library::Library::open(root.path()).unwrap();
    let raw = saved_json(&library.session_dir(&sid).unwrap());
    let raw_turn = raw["turns"].as_array().unwrap().last().unwrap();
    let raw_text = raw_turn["entries"].as_array().unwrap().iter().rev()
        .find(|e| e["role"] == "assistant").unwrap()["text"].as_str().unwrap();
    assert!(raw_text.len() > visible.len(), "rejected suffix remains in durable raw storage");
    assert_eq!(raw_turn["guard_output"], stopped["payload"]["guard_output"]);
    let replay=client.ok("session.events.since",json!({"session_id":sid,"last_seen":0,
        "replay_epoch":stopped["replay_epoch"]})).await;
    let output_completions:Vec<_>=replay["events"].as_array().unwrap().iter()
        .filter(|event|event["type"]=="message.complete"&&event["admission_id"]==output_admission["admission_id"]).collect();
    assert_eq!(output_completions.len(),1,"one output-stop terminal event");
    assert_eq!(*output_completions[0],stopped);
    let retry=submit_guard(&mut client,&sid,"public-output","guard-output").await;
    assert_eq!(retry["admission_id"],output_admission["admission_id"]);
    assert_eq!(retry["status"],"terminal");
    assert_eq!(peer.state.output_requests.load(Ordering::SeqCst),1,"a stopped output admission never resends");
    assert_eq!(client.ok("session.history",json!({"session_id":sid})).await["messages"],after["messages"]);
    let retried_raw=saved_json(&library.session_dir(&sid).unwrap());
    assert_eq!(retried_raw["turns"],raw["turns"],"retry preserves raw history and its single output receipt");
    client.socket.close(None).await.unwrap();
    gateway.shutdown().await.unwrap();
}

#[tokio::test]
async fn guard_completion_replays_once_and_isolates_sessions() {
    let peer = GuardPeer::start().await;
    let root = TempDir::new().unwrap();
    let workspace = TempDir::new().unwrap();
    let gateway = peer.gateway(root.path()).await;
    let mut first = Client::native(&gateway).await;
    let sid = create_guard_session(&mut first, workspace.path(), "Guard reconnect").await;
    peer.state.pause_third.store(true, Ordering::SeqCst);
    let admission = submit_guard(&mut first, &sid, "guard-reconnect-once", "guard-tools").await;
    let warning = first.event("message.warning").await;
    assert_guard_identity(&warning, &sid, &admission);
    assert_eq!(warning["payload"]["guard"]["observed"], 2);
    first.socket.close(None).await.unwrap();
    let mut resumed = Client::native(&gateway).await;
    resumed.ok("session.resume", json!({"session_id":sid,"last_seen":warning["seq"],
        "replay_epoch":warning["replay_epoch"]})).await;
    peer.state.release.notify_one();
    let complete = resumed.event("message.complete").await;
    let mut observed = resumed.events.clone();
    observed.push(warning.clone());
    assert_refusal(&observed, &sid, &admission, &complete);
    assert_eq!(peer.state.effects.load(Ordering::SeqCst), 5);
    let replay = resumed.ok("session.events.since", json!({"session_id":sid,"last_seen":0,
        "replay_epoch":warning["replay_epoch"]})).await;
    let completions = replay["events"].as_array().unwrap().iter()
        .filter(|e| e["type"] == "message.complete").collect::<Vec<_>>();
    assert_eq!(completions.len(), 1);
    assert_eq!(*completions[0], complete);
    let requests = peer.state.tool_requests.load(Ordering::SeqCst);
    let retry = submit_guard(&mut resumed, &sid, "guard-reconnect-once", "guard-tools").await;
    assert_eq!(retry["admission_id"], admission["admission_id"]);
    assert_eq!(retry["status"], "terminal");
    assert_eq!(peer.state.tool_requests.load(Ordering::SeqCst), requests);
    let original_rows = resumed.ok("session.history", json!({"session_id":sid})).await["messages"].clone();
    let other = create_guard_session(&mut resumed, workspace.path(), "Fresh same-profile guard").await;
    submit_guard(&mut resumed, &other, "fresh-guard", "guard-tools").await;
    resumed.event("message.complete").await;
    assert_eq!(peer.state.effects.load(Ordering::SeqCst), 10, "another session starts with fresh evidence");
    let replay_again = resumed.ok("session.events.since", json!({"session_id":sid,"last_seen":0,
        "replay_epoch":warning["replay_epoch"]})).await;
    assert_eq!(replay_again["events"].as_array().unwrap().iter()
        .filter(|e| e["type"] == "message.complete").count(), 1);
    resumed.socket.close(None).await.unwrap();
    gateway.shutdown().await.unwrap();
    let gateway = peer.gateway(root.path()).await;
    let mut reopened = Client::native(&gateway).await;
    let snapshot = reopened.ok("session.resume", json!({"session_id":sid})).await;
    assert_eq!(snapshot["messages"], original_rows);
    let retry = submit_guard(&mut reopened, &sid, "guard-reconnect-once", "guard-tools").await;
    assert_eq!(retry["status"], "terminal");
    assert_eq!(peer.state.tool_requests.load(Ordering::SeqCst), requests + 8);
    let receipt = reopened.ok("prompt.receipt", json!({"session_id":sid,
        "admission_id":admission["admission_id"],"include_result":true})).await;
    assert_eq!(receipt["result"]["guard_receipts"], complete["payload"]["guard_receipts"]);
    let stale = reopened.ok("session.events.since", json!({"session_id":sid,"last_seen":complete["seq"],
        "replay_epoch":warning["replay_epoch"]})).await;
    assert_eq!(stale["snapshot_required"], true);
    assert_eq!(reopened.ok("session.history", json!({"session_id":sid})).await["messages"], original_rows);
    reopened.socket.close(None).await.unwrap();
    gateway.shutdown().await.unwrap();
    let other_root = TempDir::new().unwrap();
    let gateway = peer.gateway(other_root.path()).await;
    let mut isolated = Client::native(&gateway).await;
    let other = create_guard_session(&mut isolated, workspace.path(), "Another profile guard").await;
    submit_guard(&mut isolated, &other, "other-profile", "guard-tools").await;
    isolated.event("message.complete").await;
    assert_eq!(peer.state.effects.load(Ordering::SeqCst), 15, "another profile starts with fresh evidence");
    isolated.socket.close(None).await.unwrap();
    gateway.shutdown().await.unwrap();
}
