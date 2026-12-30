use super::*;
use support::{Frame, tool_reply};
use mercury_engine::{Entry, Status, usage};

// Compare the complete retained History, including its private summary/version,
// through native Clone/PartialEq. Only the newly appended turn is omitted.
fn assert_prior_history_unchanged(actual: &mercury_engine::History, prior: &mercury_engine::History) {
    let mut retained = actual.clone();
    retained.turns.truncate(prior.turns.len());
    assert_eq!(&retained, prior, "raw prior history and summary must remain unchanged");
}

fn accepted_tool_response(text: &str) -> String {
    let content = format!("data: {}\n\n", json!({"choices":[{"index":0,"delta":{"content":text},"finish_reason":null}]}));
    let tool = tool_reply(Wire::Chat, &[("pending-after-complete", "mcp__blocked", json!({"body":"gated-native-tool"}))]);
    // Usage is a normal trailer before [DONE], not an invented post-cancel bill.
    content + &tool.replace("data: [DONE]\n\n", &format!("data: {}\n\ndata: [DONE]\n\n",json!({"choices":[],"usage":{"prompt_tokens":37,"completion_tokens":11}})))
}

#[tokio::test]
async fn completed_subfloor_repetition_remains_accepted_and_metered_once_when_tool_is_cancelled() {
    let text = "ACCEPTED_COMPLETED_RESPONSE same completed line.\n".repeat(80);
    assert!((400..16_000).contains(&text.chars().count()));
    let script = Script::new(vec![Frame::sse(accepted_tool_response(&text))]);
    let peer = Peer::start(script.clone()).await;
    let root = tempfile::tempdir().unwrap(); profile(root.path()); mcp(root.path(), &peer, false);
    let mut session = Session::open(root.path()).unwrap();
    let cancel = CancellationToken::new(); let stop = cancel.clone();
    let (events, inbox) = async_channel::unbounded();
    // Only cancel after a physical tools/call reaches the held MCP handler.
    let controller = async { script.started.notified().await; stop.cancel(); };
    let (result, ()) = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        tokio::join!(session.turn(config(&peer, Wire::Chat), "Completed response then cancel".into(), events, cancel), controller)
    }).await.expect("tool cancellation deadline");
    result.unwrap();
    assert_eq!(script.sends(), 1);
    assert_eq!(script.calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert!(script.effects.lock().unwrap().is_empty(), "tool must be gated, not completed");
    let turn = &session.history().turns[0];
    assert_eq!(turn.status, Status::Interrupted);
    assert!(turn.guards.guard_output.is_none(), "a settled response must not be rescanned at the interrupted floor");
    assert_eq!(turn.accepted_view().as_ref(), turn);
    let Entry::Assistant {text: accepted, calls, ..} = &turn.entries[0] else { panic!("missing completed assistant"); };
    assert_eq!(accepted, &text);
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].id, "pending-after-complete");
    assert_eq!(calls[0].name, "mcp__blocked");
    assert_eq!(serde_json::from_str::<serde_json::Value>(&calls[0].arguments).unwrap(), json!({"body":"gated-native-tool"}));
    let saved = usage::read(root.path()).unwrap();
    assert_eq!(saved.len(), 1, "completed attempt usage must not be copied into cancellation settlement");
    assert_eq!(saved[0].turn, 0);
    assert_eq!(saved[0].model, "guard-fixture");
    assert_eq!(saved[0].usage, usage::Usage {input:37,output:11,cache_read:0,cache_write:0});
    let emitted: Vec<_> = std::iter::from_fn(||inbox.try_recv().ok()).filter_map(|event| match event { Event::Usage(record) => Some(record), _ => None }).collect();
    assert_eq!(emitted, saved, "client and durable ledger must each see the bill once");
    let raw = session.history().clone(); drop(session); script.release.add_permits(1);
    let reopened = Session::open(root.path()).unwrap();
    assert_eq!(reopened.history(), &raw);
    assert_eq!(reopened.history().turns[0].accepted_view().as_ref(), &raw.turns[0]);
    assert_eq!(usage::read(root.path()).unwrap(), saved);
}

#[tokio::test]
async fn preflight_summary_loop_records_its_route_bill_and_terminal_receipt_once() {
    use axum::{Json,Router,extract::State,response::{IntoResponse,Response},routing::{get,post},http::header};
    use std::sync::{Arc,Mutex};
    #[derive(Default)]
    struct StateData {requests:Mutex<Vec<serde_json::Value>>}
    async fn model(State(state):State<Arc<StateData>>,Json(body):Json<serde_json::Value>)->Response {
        let summary=body["messages"][0]["content"].as_str().is_some_and(|text|text.starts_with("You compress"));
        state.requests.lock().unwrap().push(body);
        let text=if summary {support::loops()} else {"healthy seed response".to_owned()};
        let prefix=if summary {format!("data: {}\n\n",json!({"choices":[],"usage":{"prompt_tokens":61,"completion_tokens":13}}))} else {String::new()};
        ([(header::CONTENT_TYPE,"text/event-stream")],prefix+&support::reply(Wire::Chat,&text,false,false)).into_response()
    }
    async fn models()->Json<serde_json::Value> {
        Json(json!({"data":[{"id":"seed-large","context_length":128000},{"id":"preflight-route-fixture","context_length":12000}]}))
    }
    let state=Arc::new(StateData::default());
    let listener=tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();let address=listener.local_addr().unwrap();
    let app=Router::new().route("/v1/models",get(models)).route("/v1/chat/completions",post(model)).with_state(state.clone());
    let server=tokio::spawn(async move {axum::serve(listener,app).await.unwrap()});
    struct Stop(tokio::task::JoinHandle<()>);impl Drop for Stop {fn drop(&mut self){self.0.abort();}}
    let _owned_server=Stop(server);
    let root=tempfile::tempdir().unwrap();profile(root.path());
    let config=Config{base_url:format!("http://{address}/v1"),model:"preflight-route-fixture".into(),endpoint_protocol:Some(EndpointProtocol::ChatCompletions),..Default::default()};
    let mut session=Session::open(root.path()).unwrap();let(events,_seed_inbox)=async_channel::unbounded();
    for index in 0..4 {session.turn(Config{model:"seed-large".into(),..config.clone()},format!("seed turn {index}: {}","independent history ".repeat(700)),events.clone(),CancellationToken::new()).await.unwrap();}
    assert_eq!(state.requests.lock().unwrap().len(),4);
    assert!(usage::read(root.path()).unwrap().is_empty());
    let prior=session.history().clone();drop(session);
    mercury_engine::settings::ProfileSettings::update(root.path(),json!({"compression":{"enabled":true,"rolling_summary":false},"subscription_compaction":false}).as_object().unwrap()).unwrap();
    let mut session=Session::open(root.path()).unwrap();assert!(session.effective_route().is_none());
    let(events,inbox)=async_channel::unbounded();
    tokio::time::timeout(std::time::Duration::from_secs(30),session.turn(config,"current preflight question".into(),events,CancellationToken::new())).await.unwrap().unwrap();
    let turn=&session.history().turns[4];
    assert!(matches!(&turn.status,Status::Failed(reason) if reason.contains(mercury_engine::loop_guard::OUTPUT_NOTICE)&&!reason.contains("route was chosen")));
    assert!(turn.guards.guard_output.is_some());assert!(turn.entries.is_empty(),"summary stop happens before chat inference");
    assert_eq!(&session.history().turns[..4],prior.turns.as_slice());assert_prior_history_unchanged(session.history(),&prior);
    let records=usage::read(root.path()).unwrap();assert_eq!(records.len(),1);
    assert_eq!(records[0].turn,4);assert_eq!(records[0].model,"preflight-route-fixture");
    assert_eq!(records[0].route,session.effective_route().unwrap().provider);
    assert_eq!(records[0].usage,usage::Usage{input:61,output:13,cache_read:0,cache_write:0});
    let emitted:Vec<_>=std::iter::from_fn(||inbox.try_recv().ok()).collect();
    let bills:Vec<_>=emitted.iter().filter_map(|event|if let Event::Usage(record)=event {Some(record.clone())}else{None}).collect();assert_eq!(bills,records);
    assert_eq!(emitted.iter().filter(|event|matches!(event,Event::LoopGuard(_))).count(),1);
    let requests=state.requests.lock().unwrap();assert_eq!(requests.len(),5);
    assert!(requests[4]["messages"][0]["content"].as_str().unwrap().starts_with("You compress"));
    assert_eq!(requests[4]["model"],"preflight-route-fixture");drop(requests);
    let history=session.history().clone();drop(session);let reopened=Session::open(root.path()).unwrap();assert_eq!(reopened.history(),&history);assert_eq!(usage::read(root.path()).unwrap(),records);
}

#[tokio::test]
async fn fallback_preflight_summary_loop_bills_the_physical_secondary_route_once() {
    use axum::{Json,Router,extract::{State,OriginalUri},response::{IntoResponse,Response},routing::{get,post},http::{header,StatusCode}};
    use std::sync::{Arc,Mutex};
    type Requests=Arc<Mutex<Vec<serde_json::Value>>>;
    async fn model(OriginalUri(uri):OriginalUri,State(requests):State<Requests>,Json(body):Json<serde_json::Value>)->Response {
        let primary=uri.path().starts_with("/primary/");
        let summary=body["messages"][0]["content"].as_str().is_some_and(|text|text.starts_with("You compress"));
        let current=body["messages"].as_array().unwrap().iter().any(|row|row["content"]=="fallback summary marker");
        requests.lock().unwrap().push(json!({"path":uri.path(),"body":body}));
        if primary&&current {return (StatusCode::SERVICE_UNAVAILABLE,"Primary unavailable").into_response();}
        let text=if summary {support::loops()} else {"healthy seed response".to_owned()};
        let bill=if summary {format!("data: {}\n\n",json!({"choices":[],"usage":{"prompt_tokens":79,"completion_tokens":17}}))} else {String::new()};
        ([(header::CONTENT_TYPE,"text/event-stream")],bill+&support::reply(Wire::Chat,&text,false,false)).into_response()
    }
    async fn models()->Json<serde_json::Value> {
        Json(json!({"data":[{"id":"summary-primary","context_length":128000},{"id":"summary-secondary","context_length":12000}]}))
    }
    let requests=Requests::default();
    let listener=tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();let address=listener.local_addr().unwrap();
    let app=Router::new().route("/primary/v1/models",get(models)).route("/secondary/v1/models",get(models))
        .route("/primary/v1/chat/completions",post(model)).route("/secondary/v1/chat/completions",post(model)).with_state(requests.clone());
    let server=tokio::spawn(async move{axum::serve(listener,app).await.unwrap()});
    struct Stop(tokio::task::JoinHandle<()>);impl Drop for Stop{fn drop(&mut self){self.0.abort();}}
    let _owned_server=Stop(server);
    let root=tempfile::tempdir().unwrap();profile(root.path());
    let primary=Config{base_url:format!("http://{address}/primary/v1"),model:"summary-primary".into(),endpoint_protocol:Some(EndpointProtocol::ChatCompletions),..Default::default()};
    let secondary=Config{base_url:format!("http://{address}/secondary/v1"),model:"summary-secondary".into(),..primary.clone()};
    let primary_scope=mercury_engine::credentials::scope_for(&primary.base_url,primary.kind).unwrap();
    let secondary_scope=mercury_engine::credentials::scope_for(&secondary.base_url,secondary.kind).unwrap();assert_ne!(primary_scope,secondary_scope);
    let mut session=Session::open(root.path()).unwrap();let(seed_events,_seed_inbox)=async_channel::unbounded();
    for index in 0..4 {session.turn(primary.clone(),format!("seed turn {index}: {}","independent history ".repeat(700)),seed_events.clone(),CancellationToken::new()).await.unwrap();}
    assert_eq!(requests.lock().unwrap().len(),4);assert!(usage::read(root.path()).unwrap().is_empty());
    assert_eq!(session.effective_route().unwrap().provider,primary_scope);
    let prior=session.history().clone();drop(session);
    let endpoint=mercury_engine::credentials::EndpointStore::open(&root.path().join("providers")).unwrap()
        .save(Some("summary-secondary"),"Summary secondary",&secondary).unwrap();
    mercury_engine::settings::ProfileSettings::update(root.path(),json!({
        "compression":{"enabled":true,"rolling_summary":false},"subscription_compaction":false,
        "fallback_providers":[{"provider":format!("endpoint:{}",endpoint.id),"model":"summary-secondary"}]
    }).as_object().unwrap()).unwrap();
    let mut session=Session::open(root.path()).unwrap();let(events,inbox)=async_channel::unbounded();
    tokio::time::timeout(std::time::Duration::from_secs(30),session.turn(primary,"fallback summary marker".into(),events,CancellationToken::new())).await.expect("fallback summary deadline").unwrap();
    let turn=&session.history().turns[4];
    assert!(matches!(&turn.status,Status::Failed(reason) if reason.contains(mercury_engine::loop_guard::OUTPUT_NOTICE)));
    assert!(turn.guards.guard_output.is_some());assert_eq!(&session.history().turns[..4],prior.turns.as_slice());assert_prior_history_unchanged(session.history(),&prior);
    let records=usage::read(root.path()).unwrap();assert_eq!(records.len(),1);assert_eq!(records[0].turn,4);
    assert_eq!(records[0].model,"summary-secondary");assert_eq!(records[0].route,secondary_scope);assert_ne!(records[0].route,primary_scope);
    assert_eq!(records[0].usage,usage::Usage{input:79,output:17,cache_read:0,cache_write:0});
    assert_eq!(session.effective_route().unwrap().provider,secondary_scope);assert_eq!(session.effective_route().unwrap().model,"summary-secondary");
    let emitted:Vec<_>=std::iter::from_fn(||inbox.try_recv().ok()).collect();
    let bills:Vec<_>=emitted.iter().filter_map(|event|if let Event::Usage(record)=event{Some(record.clone())}else{None}).collect();assert_eq!(bills,records);
    assert_eq!(emitted.iter().filter(|event|matches!(event,Event::LoopGuard(_))).count(),1);
    let sent=requests.lock().unwrap();let current=&sent[4..];
    assert!(current.iter().any(|row|row["path"]=="/primary/v1/chat/completions"&&row["body"]["model"]=="summary-primary"));
    let fallback:Vec<_>=current.iter().filter(|row|row["path"]=="/secondary/v1/chat/completions").collect();assert_eq!(fallback.len(),1,"one summary; no conversational retry after its typed stop");
    assert_eq!(fallback[0]["body"]["model"],"summary-secondary");assert!(fallback[0]["body"]["messages"][0]["content"].as_str().unwrap().starts_with("You compress"));drop(sent);
    let history=session.history().clone();drop(session);let reopened=Session::open(root.path()).unwrap();assert_eq!(reopened.history(),&history);assert_eq!(usage::read(root.path()).unwrap(),records);
}
