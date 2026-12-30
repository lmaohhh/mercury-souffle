//! Approve tools in model order and overlap only the HTTP calls to one eligible session.
use super::{
    Event, PromptSnapshot, ToolCall, denial_result, hosted_effects, plugin_hooks, request_approval,
    settings::ProfileSettings, unavailable_tool,
};
use crate::mcp::Mcp;
use anyhow::Result;
use async_channel::Sender;
use futures_util::{StreamExt, stream};
use serde_json::{Value, json};
use std::path::Path;

const IN_FLIGHT_LIMIT: usize = 8;

pub(super) struct Batch<'a> {
    server: usize,
    calls: Vec<(&'a ToolCall, &'a Value)>,
}

impl<'a> Batch<'a> {
    pub(super) fn select(
        calls: &'a [ToolCall],
        saved: &'a PromptSnapshot,
        live: &PromptSnapshot,
        servers: &[Mcp],
        profile: &Path,
    ) -> Option<Self> {
        let [first, _, ..] = calls else { return None };
        let owner = saved.owners.get(&first.name)?;
        let server = servers
            .iter()
            .position(|server| server.owner() == Some(owner.as_str()))?;
        let connection = &servers[server];
        let settings = ProfileSettings::load(profile).ok()?;
        if !connection.supports_parallel(&settings) || !connection.current(profile, &settings) {
            return None;
        }
        let calls: Vec<_> = calls
            .iter()
            .map_while(|call| {
                let advertised = saved
                    .tools
                    .iter()
                    .find(|spec| spec["function"]["name"] == call.name)?;
                let live_spec = live
                    .tools
                    .iter()
                    .find(|spec| spec["function"]["name"] == call.name);
                (saved.owners.get(&call.name) == Some(owner)
                    && live.owners.get(&call.name) == Some(owner)
                    && live_spec == Some(advertised)
                    && settings.tool_enabled(&call.name)
                    && connection.matches_spec(&call.name, advertised))
                .then_some((call, advertised))
            })
            .collect();
        (calls.len() > 1).then_some(Self { server, calls })
    }

    pub(super) async fn run(
        self, servers: &mut [Mcp], settings: &ProfileSettings, profile: &Path, events: &Sender<Event>,
    ) -> Result<Vec<(bool, Value)>> {
        let guard = crate::tool_runtime::ToolRuntime::current();
        if let Some(guard) = &guard {
            let calls: Vec<_> = self.calls.iter().map(|(call,_)|(*call).clone()).collect();
            let admissions = calls.iter().map(|call|guard.claim(call)).collect();
            guard.1.lock().expect("tool journal poisoned").begin(&calls,admissions);
        }
        let mut results = vec![(false, unavailable_tool());self.calls.len()];
        let server = self.server;
        let approved = self.approve(servers,settings,profile,events,&guard,&mut results).await?;
        dispatch(&mut servers[server],approved,profile,&guard,&mut results).await?;
        if let Some(guard) = &guard {
            {
                let mut journal = guard.1.lock().expect("tool journal poisoned");
                for (index,value) in results.iter().enumerate() {
                    if matches!(journal.slots[index].phase,crate::tool_journal::Phase::NotStarted) {
                        journal.complete(index,value.clone());
                    }
                }
            }
            guard.observe_journal(events);
        }
        Ok(results)
    }

    async fn approve(
        self, servers: &mut [Mcp], settings: &ProfileSettings, profile: &Path, events: &Sender<Event>,
        guard: &Option<crate::tool_runtime::ToolRuntime>, results: &mut [(bool,Value)],
    ) -> Result<Vec<Approved<'a>>> {
        let mut approved = Vec::new();
        for (index,(call,spec)) in self.calls.into_iter().enumerate() {
            hosted_effects::check()?;
            if !ProfileSettings::load(profile).is_ok_and(|current| current.tool_enabled(&call.name)
                && servers[self.server].current(profile,&current)) { continue; }
            if let Some(message) = plugin_hooks::pre_tool_call(servers,call,None).await {
                results[index].1 = json!({"error":message});
                journal_complete(guard,index,&results[index]);
                continue;
            }
            let Ok(args @ Value::Object(_)) = serde_json::from_str(&call.arguments) else {
                results[index].1 = json!({"error":"Tool arguments must be a JSON object"});
                if let Some(guard) = guard { guard.1.lock().expect("tool journal poisoned").validation(index); }
                journal_complete(guard,index,&results[index]);
                continue;
            };
            if let Some(refused) = refusal(guard,index,call,events) {
                results[index].1 = refused;
                journal_complete(guard,index,&results[index]);
                continue;
            }
            if settings.needs_approval(&call.name,false,true)
                && !request_approval(call.clone(),events,settings.approval_timeout).await? {
                results[index].1 = denial_result();
                journal_complete(guard,index,&results[index]);
                continue;
            }
            approved.push((index,call,spec,args));
        }
        Ok(approved)
    }
}

type Approved<'a> = (usize,&'a ToolCall,&'a Value,Value);

fn refusal(guard: &Option<crate::tool_runtime::ToolRuntime>, index: usize, call: &ToolCall, events: &Sender<Event>) -> Option<Value> {
    let guard = guard.as_ref()?;
    let refused = {
        let mut journal = guard.1.lock().expect("tool journal poisoned");
        if matches!(journal.slots[index].admission,Some(crate::loop_guard::tools::Admission::Refuse(_))) {
            journal.slots[index].admission.take()
        } else { None }
    };
    match refused {
        Some(crate::loop_guard::tools::Admission::Refuse(receipt)) => Some(guard.refuse(receipt,call,None,events)),
        _ => None,
    }
}

async fn dispatch(
    server: &mut Mcp, approved: Vec<Approved<'_>>, profile: &Path,
    guard: &Option<crate::tool_runtime::ToolRuntime>, results: &mut [(bool,Value)],
) -> Result<()> {
    if approved.is_empty() || !ProfileSettings::load(profile).is_ok_and(|current| server.current(profile,&current))
        || server.refresh_tools().await.is_err() { return Ok(()); }
    let Ok(current) = ProfileSettings::load(profile) else { return Ok(()); };
    if !server.current(profile,&current) { return Ok(()); }
    let parallel = server.supports_parallel(&current);
    let mut ready = Vec::new();
    for (index,call,spec,args) in approved {
        if !server.matches_spec(&call.name,spec) || !ProfileSettings::load(profile)
            .is_ok_and(|current| current.tool_enabled(&call.name) && server.current(profile,&current)) { continue; }
        if parallel { ready.push((index,server.prepare_parallel(&call.name,args)?)); }
        else {
            let _effect = hosted_effects::enter()?;
            if let Some(guard) = guard { guard.1.lock().expect("tool journal poisoned").dispatched(index); }
            results[index] = complete_result(guard,index,server.call(&call.name,&args).await.map(Some));
        }
    }
    let finished = stream::iter(ready.into_iter().map(|(index,call)| {
        let guard = guard.clone();
        async move {
            if let Some(guard) = &guard { guard.1.lock().expect("tool journal poisoned").dispatched(index); }
            let value = complete_result(&guard,index,call.run().await);
            (index,value)
        }
    })).buffer_unordered(IN_FLIGHT_LIMIT);
    futures_util::pin_mut!(finished);
    while let Some((index,value)) = finished.next().await { results[index] = value; }
    Ok(())
}

fn journal_complete(guard: &Option<crate::tool_runtime::ToolRuntime>,index: usize,value: &(bool,Value)) {
    if let Some(guard) = guard { guard.1.lock().expect("tool journal poisoned").complete(index,value.clone()); }
}

fn complete_result(guard: &Option<crate::tool_runtime::ToolRuntime>, index: usize, value: Result<Option<Value>>) -> (bool,Value) {
    if let (Some(guard),Err(error)) = (guard,&value) {
        guard.1.lock().expect("tool journal poisoned").slots[index].kind = crate::mcp::failure_kind(error);
    }
    let value = result(value);
    journal_complete(guard,index,&value);
    value
}

fn result(value: Result<Option<Value>>) -> (bool, Value) {
    match value {
        Ok(Some(value)) => (true, value),
        Ok(None) => (false, unavailable_tool()),
        Err(error) => (true, json!({"error":format!("{error:#}")})),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Entry, Session, Status, Turn};
    use axum::{
        Json, Router, extract::State, http::StatusCode, response::IntoResponse, routing::post,
    };
    use std::{
        sync::{
            Arc, Mutex,
            atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst},
        },
        time::Duration,
    };

    #[derive(Default)]
    struct Endpoint {
        retired: AtomicBool,
        retire_after_call: AtomicBool,
        changed_schema: AtomicBool,
        lists: AtomicUsize,
        calls: Mutex<Vec<String>>,
    }

    struct Fixture {
        profile: tempfile::TempDir,
        endpoint: Arc<Endpoint>,
        servers: [Mcp; 1],
        listener: tokio::task::JoinHandle<()>,
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            self.listener.abort();
        }
    }

    impl Fixture {
        async fn open() -> Self {
            let profile = tempfile::tempdir().unwrap();
            let endpoint = Arc::new(Endpoint::default());
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}/mcp", listener.local_addr().unwrap());
            ProfileSettings::update(profile.path(), json!({
                "mcp_server_settings": {
                    (&url): {"supports_parallel_tool_calls":true,"sampling":{"enabled":false},"elicitation":{"enabled":false}}
                }
            }).as_object().unwrap()).unwrap();
            let router = Router::new()
                .route(
                    "/mcp",
                    post(respond).delete(|| async { StatusCode::NO_CONTENT }),
                )
                .with_state(endpoint.clone());
            let listener = tokio::spawn(async move {
                axum::serve(listener, router).await.unwrap();
            });
            let authority = endpoint.clone();
            let server = Mcp::connect_http(&url, None, vec![], "fixture")
                .await
                .unwrap()
                .bound(profile.path(), "owner".into(), move |_, _| {
                    !authority.retired.load(SeqCst)
                });
            Self {
                profile,
                endpoint,
                servers: [server],
                listener,
            }
        }

        fn snapshot(&self) -> PromptSnapshot {
            let tools = self.servers[0].specs();
            let owners = tools
                .iter()
                .map(|tool| {
                    (
                        tool["function"]["name"].as_str().unwrap().into(),
                        "owner".into(),
                    )
                })
                .collect();
            PromptSnapshot {
                system: String::new(),
                host_system: None,
                memory_prompt: None, plugin_prompt: String::new(),
                plugin_references: Vec::new(),
                tools,
                owners,
            }
        }

        async fn run(&mut self, batch: Batch<'_>, mode: &str) -> Vec<(bool, Value)> {
            let settings = ProfileSettings {
                approval_mode: mode.into(),
                ..ProfileSettings::default()
            };
            let (events, messages) = async_channel::unbounded();
            let results = tokio::time::timeout(
                Duration::from_secs(4),
                batch.run(&mut self.servers, &settings, self.profile.path(), &events),
            )
            .await
            .expect("no approval should be requested")
            .unwrap();
            assert!(messages.try_recv().is_err());
            results
        }
    }

    async fn respond(
        State(endpoint): State<Arc<Endpoint>>,
        Json(request): Json<Value>,
    ) -> impl IntoResponse {
        let id = &request["id"];
        match request["method"].as_str().unwrap() {
            "initialize" => ([("mcp-session-id", "fixture-session")], Json(json!({
                "jsonrpc":"2.0","id":id,"result":{"protocolVersion":"2025-06-18","capabilities":{"tools":{}}}
            }))).into_response(),
            "notifications/initialized" => StatusCode::ACCEPTED.into_response(),
            "tools/list" => {
                endpoint.lists.fetch_add(1, SeqCst);
                let description = if endpoint.changed_schema.load(SeqCst) { "Replacement" } else { "Second" };
                Json(json!({"jsonrpc":"2.0","id":id,"result":{"tools":[
                    {"name":"first","description":"First","inputSchema":{"type":"object"}},
                    {"name":"second","description":description,"inputSchema":{"type":"object"}}
                ]}})).into_response()
            }
            "tools/call" => {
                endpoint.calls.lock().unwrap().push(request["params"]["name"].as_str().unwrap().into());
                if endpoint.retire_after_call.load(SeqCst) {
                    endpoint.retired.store(true, SeqCst);
                }
                Json(json!({"jsonrpc":"2.0","id":id,"result":{"content":[]}})).into_response()
            }
            method => panic!("unexpected MCP method {method}"),
        }
    }

    fn pair() -> [ToolCall; 2] {
        ["first", "second"].map(|name| ToolCall {
            id: name.into(),
            name: format!("fixture__{name}"),
            arguments: "{}".into(),
        })
    }

    #[tokio::test]
    async fn selects_only_a_current_prefix_with_matching_owners_and_definitions() {
        let fixture = Fixture::open().await;
        let saved = fixture.snapshot();
        let calls = pair();
        let select = |saved, live| {
            Batch::select(
                &calls,
                saved,
                live,
                &fixture.servers,
                fixture.profile.path(),
            )
        };
        assert_eq!(select(&saved, &saved).unwrap().calls.len(), 2);
        let mut foreign = saved.clone();
        foreign
            .owners
            .insert(calls[1].name.clone(), "another-owner".into());
        assert!(select(&saved, &foreign).is_none());
        assert!(select(&foreign, &saved).is_none());
        let mut changed = saved.clone();
        let second = changed
            .tools
            .iter_mut()
            .find(|tool| tool["function"]["name"] == calls[1].name)
            .unwrap();
        second["function"]["description"] = json!("Replacement");
        assert!(select(&saved, &changed).is_none());
        assert!(select(&changed, &changed).is_none());
        fixture.endpoint.retired.store(true, SeqCst);
        assert!(select(&saved, &saved).is_none());
    }

    #[tokio::test]
    async fn revoked_and_empty_batches_do_not_ask_for_approval_or_discover_tools() {
        let mut fixture = Fixture::open().await;
        let snapshot = fixture.snapshot();
        let calls = pair();
        let batch = Batch::select(
            &calls,
            &snapshot,
            &snapshot,
            &fixture.servers,
            fixture.profile.path(),
        )
        .unwrap();
        fixture.endpoint.retired.store(true, SeqCst);
        assert_eq!(
            fixture.run(batch, "smart").await,
            vec![(false, unavailable_tool()); 2]
        );
        assert_eq!(fixture.endpoint.lists.load(SeqCst), 1);
        fixture.endpoint.retired.store(false, SeqCst);
        let malformed = pair().map(|mut call| {
            call.arguments = "[]".into();
            call
        });
        let batch = Batch::select(
            &malformed,
            &snapshot,
            &snapshot,
            &fixture.servers,
            fixture.profile.path(),
        )
        .unwrap();
        assert_eq!(
            fixture.run(batch, "smart").await,
            vec![
                (
                    false,
                    json!({"error":"Tool arguments must be a JSON object"})
                );
                2
            ]
        );
        assert_eq!(fixture.endpoint.lists.load(SeqCst), 1);
        assert!(fixture.endpoint.calls.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn rejects_a_replaced_definition_after_refresh() {
        let mut fixture = Fixture::open().await;
        let snapshot = fixture.snapshot();
        let calls = pair();
        let batch = Batch::select(
            &calls,
            &snapshot,
            &snapshot,
            &fixture.servers,
            fixture.profile.path(),
        )
        .unwrap();
        fixture.endpoint.changed_schema.store(true, SeqCst);
        let results = fixture.run(batch, "off").await;
        assert!(results[0].0);
        assert_eq!(results[1], (false, unavailable_tool()));
        assert_eq!(*fixture.endpoint.calls.lock().unwrap(), ["first"]);
    }

    #[tokio::test]
    async fn serial_fallback_rechecks_authority_after_the_first_request() {
        let mut fixture = Fixture::open().await;
        let snapshot = fixture.snapshot();
        let calls = pair();
        let batch = Batch::select(
            &calls,
            &snapshot,
            &snapshot,
            &fixture.servers,
            fixture.profile.path(),
        )
        .unwrap();
        ProfileSettings::update(
            fixture.profile.path(),
            json!({"mcp_server_settings":{}}).as_object().unwrap(),
        )
        .unwrap();
        fixture.endpoint.retire_after_call.store(true, SeqCst);
        let results = fixture.run(batch, "off").await;
        assert!(results[0].0);
        assert_eq!(results[1], (false, unavailable_tool()));
        assert_eq!(*fixture.endpoint.calls.lock().unwrap(), ["first"]);
    }

    async fn next_approval(inbox:&async_channel::Receiver<Event>)->(ToolCall,Sender<bool>) {
        loop {
            let event=inbox.recv().await.expect("approval channel closed");
            if let Event::Approval{call,answer,..}=event {return (call,answer);}
        }
    }

    #[tokio::test]
    async fn batch_admission_and_observation_ignore_completion_schedule() {
        use crate::loop_guard_test_support::{Wire,Peer,Script,Frame,reply,tool_reply};
        use crate::loop_guard::{GuardAction,GuardCode};
        for seeds in [1,4] {
            for reverse in [false,true] {
                let args=json!({"body":"same"});let mut frames=Vec::new();
                for i in 0..seeds {frames.push(Frame::sse(tool_reply(Wire::Chat,&[(&format!("seed-{i}"),"mcp__failure",args.clone())])));}
                // Consecutive same-owner calls are essential: a native write between
                // these calls would silently bypass Batch::select.
                frames.push(Frame::sse(tool_reply(Wire::Chat,&[("a","mcp__failure",args.clone()),("c","mcp__failure",args.clone())])));
                frames.push(Frame::sse(tool_reply(Wire::Chat,&[("next","mcp__failure",args.clone())])));
                frames.push(Frame::sse(reply(Wire::Chat,"finished",false,false)));
                let script=Script::new(frames);let gates=[script.gate(seeds),script.gate(seeds+1)];
                let peer=Peer::start(script.clone()).await;let root=tempfile::tempdir().unwrap();let url=format!("{}/mcp",peer.url);
                crate::connector::save(root.path(),&url,"",false).unwrap();
                ProfileSettings::update(root.path(),json!({"approval_mode":"manual","memory_provider":"off","compression":{"enabled":false},"mcp_server_settings":{(url):{"supports_parallel_tool_calls":true,"sampling":{"enabled":false},"elicitation":{"enabled":false}}}}).as_object().unwrap()).unwrap();
                let mut session=Session::open(root.path()).unwrap();let(events,inbox)=async_channel::unbounded();
                let control=async {
                    for i in 0..seeds {
                        let(call,answer)=next_approval(&inbox).await;assert_eq!(call.id,format!("seed-{i}"));answer.send(true).await.unwrap();
                    }
                    for id in ["a","c"] {
                        let(call,answer)=next_approval(&inbox).await;assert_eq!(call.id,id);
                        assert_eq!(script.calls.load(SeqCst),seeds,"both batch admissions/approvals precede any sibling dispatch");
                        answer.send(true).await.unwrap();
                    }
                    for gate in &gates {gate.entered().await;}
                    // Native prepare_parallel allocates numeric RPC IDs in original
                    // slot order; do not assume HTTP handler arrival order is that order.
                    let mut slots=[0,1];slots.sort_by_key(|index|gates[*index].rpc_id.load(SeqCst));
                    let rpc_ids=slots.map(|index|gates[index].rpc_id.load(SeqCst));
                    assert!(rpc_ids[0]<rpc_ids[1]);
                    let schedule=if reverse {[slots[1],slots[0]]}else{slots};
                    for index in schedule {gates[index].release.add_permits(1);gates[index].finished().await;}
                    if seeds==1 {
                        let(call,answer)=next_approval(&inbox).await;assert_eq!(call.id,"next");answer.send(true).await.unwrap();
                    }
                    (rpc_ids,schedule.map(|index|seeds+index))
                };
                let(result,(rpc_ids,schedule))=tokio::time::timeout(Duration::from_secs(30),async {
                    tokio::join!(session.turn(crate::Config{base_url:format!("{}/v1",peer.url),model:"guard-fixture".into(),endpoint_protocol:Some(crate::EndpointProtocol::ChatCompletions),..Default::default()},"freeze this MCP reply".into(),events,crate::CancellationToken::new()),control)
                }).await.expect("same-owner batch deadline");result.unwrap();
                let turn=&session.history().turns[0];assert_eq!(turn.status,Status::Complete);
                let results:Vec<_>=turn.entries.iter().filter_map(|entry|match entry {Entry::Tool{id,approved,result,..}=>Some((id.as_str(),*approved,result.as_str())),_=>None}).collect();
                assert_eq!(results.len(),seeds+3);
                for (index,id) in ["a","c"].into_iter().enumerate() {
                    let result=results[seeds+index];assert_eq!((result.0,result.1),(id,true));
                    let expected=json!({"isError":true,"error":"fixture failure","fixture_request_id":rpc_ids[index]}).to_string();
                    assert!(result.2.starts_with(&expected),"{id} must retain its own raw result before any guard notice: {}",result.2);
                }
                let completed=script.completion_order.lock().unwrap();assert_eq!(&completed[seeds..seeds+2],&schedule);
                assert_eq!(results[seeds+2].0,"next");assert_eq!(results[seeds+2].1,seeds==1);
                let warning_ids:Vec<_>=turn.guards.guard_receipts.iter().filter(|r|r.code==GuardCode::ExactFailure&&r.action==GuardAction::Warn).map(|r|r.tool_call_id.as_deref().unwrap()).collect();
                assert_eq!(warning_ids,if seeds==1 {vec!["a"]}else{vec!["seed-1"]},"second-failure observation belongs to model order, not completion order");
                if seeds==4 {
                    let refusal=turn.guards.guard_receipts.iter().find(|r|r.tool_call_id.as_deref()==Some("next")&&r.action==GuardAction::RefuseAction).unwrap();
                    assert_eq!(refusal.code,GuardCode::ExactFailure);assert_eq!(refusal.observed,6);assert_eq!(refusal.threshold,5);
                    assert!(results[seeds+2].2.contains("tool_loop_refused"));
                }
                assert_eq!(script.calls.load(SeqCst),seeds+2+usize::from(seeds==1));
                assert_eq!(script.effects.lock().unwrap().len(),script.calls.load(SeqCst));assert_eq!(script.sends(),seeds+3);
            }
        }
    }

    #[tokio::test]
    async fn parallel_batch_reverses_client_completions_but_observes_original_slots() {
        use crate::loop_guard_test_support::{Peer,Script};
        use crate::loop_guard::{GuardAction,GuardCode};
        use crate::tool_journal::Phase;
        for reverse in [false,true] {
            let script=Script::new(vec![]);let peer=Peer::start(script.clone()).await;let root=tempfile::tempdir().unwrap();let url=format!("{}/mcp",peer.url);
            ProfileSettings::update(root.path(),json!({"approval_mode":"off","mcp_server_settings":{(url.clone()):{"supports_parallel_tool_calls":true,"sampling":{"enabled":false},"elicitation":{"enabled":false}}}}).as_object().unwrap()).unwrap();
            let mut servers=[Mcp::connect_http(&url,None,vec![],"mcp").await.unwrap().bound(root.path(),"fixture-owner".into(),|_,_|true)];
            let tools=servers[0].specs();let owners=tools.iter().map(|spec|(spec["function"]["name"].as_str().unwrap().to_owned(),"fixture-owner".to_owned())).collect();
            let snapshot=PromptSnapshot{system:String::new(),host_system:None,memory_prompt:None,plugin_prompt:String::new(),plugin_references:vec![],tools,owners};
            let settings=ProfileSettings::load(root.path()).unwrap();let guard=crate::tool_runtime::ToolRuntime::new(100);let(events,_)=async_channel::unbounded();
            let call=|id:&str,body:&str|ToolCall{id:id.into(),name:"mcp__failure".into(),arguments:json!({"body":body}).to_string()};
            // Seed through the same real native Batch adapter, not manually injected outcomes.
            let seeds=[call("seed-hot","same"),call("seed-other","other")];guard.freeze(0,&seeds,&snapshot.owners).unwrap();
            let batch=Batch::select(&seeds,&snapshot,&snapshot,&servers,root.path()).expect("real same-owner seed batch");
            let seeded=tokio::time::timeout(Duration::from_secs(10),guard.scope(batch.run(&mut servers,&settings,root.path(),&events))).await.expect("seed batch deadline").unwrap();assert!(seeded.iter().all(|(approved,_)|*approved));
            for call in &seeds {guard.1.lock().unwrap().acknowledge(&call.id);}
            let calls=[call("a","same"),call("c","same")];guard.freeze(1,&calls,&snapshot.owners).unwrap();let gates=[script.gate(2),script.gate(3)];
            let batch=Batch::select(&calls,&snapshot,&snapshot,&servers,root.path()).expect("real same-owner controlled batch");assert_eq!(batch.calls.len(),2);
            let control=async {
                for gate in &gates {gate.entered().await;}
                let mut slots=[0,1];slots.sort_by_key(|index|gates[*index].rpc_id.load(SeqCst));let rpc_ids=slots.map(|index|gates[index].rpc_id.load(SeqCst));assert!(rpc_ids[0]<rpc_ids[1]);
                let first=usize::from(reverse);let second=1-first;gates[slots[first]].release.add_permits(1);
                tokio::time::timeout(Duration::from_secs(10),async {
                    loop {
                        let completed=matches!(&guard.1.lock().unwrap().slots[first].phase,Phase::Completed(true,_));
                        if completed {break;}
                        tokio::task::yield_now().await;
                    }
                }).await.expect("first native client completion must reach its journal slot");
                assert!(matches!(&guard.1.lock().unwrap().slots[second].phase,Phase::Dispatched),"the opposite native completion remains gated");
                gates[slots[second]].release.add_permits(1);rpc_ids
            };
            let(results,rpc_ids)=tokio::time::timeout(Duration::from_secs(30),guard.scope(async {
                tokio::join!(batch.run(&mut servers,&settings,root.path(),&events),control)
            })).await.expect("opposite native completions deadline");let results=results.unwrap();
            for (index,(approved,value)) in results.iter().enumerate() {assert!(*approved);assert_eq!(*value,json!({"isError":true,"error":"fixture failure","fixture_request_id":rpc_ids[index]}));}
            let log=guard.log();let warnings:Vec<_>=log.guard_receipts.iter().filter(|r|r.code==GuardCode::ExactFailure&&r.action==GuardAction::Warn).map(|r|r.tool_call_id.as_deref().unwrap()).collect();assert_eq!(warnings,["a"],"second failure is the first original slot even when c completed first");
            assert!(guard.1.lock().unwrap().slots.iter().all(|slot|slot.observed));assert_eq!(script.calls.load(SeqCst),4);assert_eq!(script.effects.lock().unwrap().len(),4);
        }
    }

    #[tokio::test]
    async fn landed_progress_in_a_separate_reply_earns_only_one_failure_retry() {
        use crate::loop_guard_test_support::{Wire,Peer,Script,Frame,reply,tool_reply};
        for parallel in [false,true] {
            let args=json!({"body":"same"});let mut frames=Vec::new();
            for i in 0..5 {frames.push(Frame::sse(tool_reply(Wire::Chat,&[(&format!("seed-{i}"),"mcp__failure",args.clone())])));}
            frames.push(Frame::sse(tool_reply(Wire::Chat,&[("a","mcp__failure",args.clone()),("c","mcp__failure",args.clone())])));
            frames.push(Frame::sse(tool_reply(Wire::Chat,&[("progress","write_file",json!({"path":"progress.txt","content":"landed"}))])));
            frames.push(Frame::sse(tool_reply(Wire::Chat,&[("next","mcp__failure",args.clone())])));
            frames.push(Frame::sse(tool_reply(Wire::Chat,&[("again","mcp__failure",args.clone())])));
            frames.push(Frame::sse(reply(Wire::Chat,"finished",false,false)));
            let script=Script::new(frames);let peer=Peer::start(script.clone()).await;let root=tempfile::tempdir().unwrap();let url=format!("{}/mcp",peer.url);
            crate::connector::save(root.path(),&url,"",false).unwrap();
            ProfileSettings::update(root.path(),json!({"approval_mode":"off","memory_provider":"off","compression":{"enabled":false},"mcp_server_settings":{(url):{"supports_parallel_tool_calls":parallel,"sampling":{"enabled":false},"elicitation":{"enabled":false}}}}).as_object().unwrap()).unwrap();
            // The consumer must outlive the turn's terminal Snapshot publication.
            let mut session=Session::open(root.path()).unwrap();let(events,_inbox)=async_channel::unbounded();
            tokio::time::timeout(Duration::from_secs(30),session.turn(crate::Config{base_url:format!("{}/v1",peer.url),model:"guard-fixture".into(),endpoint_protocol:Some(crate::EndpointProtocol::ChatCompletions),..Default::default()},"one progress credit".into(),events,crate::CancellationToken::new())).await.expect("progress fixture deadline").unwrap();
            let turn=&session.history().turns[0];assert_eq!(turn.status,Status::Complete);
            for id in ["a","c","again"] {assert!(turn.entries.iter().any(|entry|matches!(entry,Entry::Tool{id:key,approved:false,result,..} if key==id&&result.contains("tool_loop_refused"))));}
            assert!(turn.entries.iter().any(|entry|matches!(entry,Entry::Tool{id,approved:true,result,..} if id=="next"&&result.contains("fixture failure"))));
            assert_eq!(std::fs::read_to_string(session.workspace_root().join("progress.txt")).unwrap(),"landed");
            assert_eq!(script.calls.load(SeqCst),6);assert_eq!(script.effects.lock().unwrap().len(),6);assert_eq!(script.sends(),10);
        }
    }

    #[tokio::test]
    async fn publishing_results_preserves_skill_scope_and_file_pages() {
        let profile = tempfile::tempdir().unwrap();
        let mut session = Session::open(profile.path()).unwrap();
        session.settings.tool_output_bytes = 512;
        session.history.turns.push(Turn { guards: Default::default(),
            prompt: "fixture".into(),
            message_times: vec![],
            attachments: vec![],
            context: String::new(),
            model: "fixture".into(),
            entries: vec![],
            status: Status::Running,
        });
        let (events, _messages) = async_channel::unbounded();
        let scope = ["owned".into()].into_iter().collect();
        let skills = json!({"skills":[{"id":"owned"},{"id":"other"}]});
        let page = json!({"content":"x".repeat(1024),"next_offset":1024});
        for (name, output) in [
            ("skills_list", &skills),
            ("fixture__first", &skills),
            ("read_file", &page),
            ("fixture__second", &page),
        ] {
            let call = ToolCall {
                id: name.into(),
                name: name.into(),
                arguments: "{}".into(),
            };
            session
                .finish_tool(
                    0,
                    call,
                    (true, output.to_string(), None, None),
                    &mut [],
                    Some(&scope),
                    &events,
                    true,
                )
                .await
                .unwrap();
        }
        let results: Vec<_> = session.history.turns[0]
            .entries
            .iter()
            .map(|entry| {
                let Entry::Tool { result, .. } = entry else {
                    panic!("expected tool result")
                };
                result
            })
            .collect();
        assert_eq!(
            serde_json::from_str::<Value>(results[0]).unwrap(),
            json!({"skills":[{"id":"owned"}]})
        );
        assert_eq!(serde_json::from_str::<Value>(results[1]).unwrap(), skills);
        assert_eq!(serde_json::from_str::<Value>(results[2]).unwrap(), page);
        assert!(results[3].len() <= 512);
    }
}
