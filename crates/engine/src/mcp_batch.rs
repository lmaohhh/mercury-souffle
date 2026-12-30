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

    #[tokio::test]
    async fn batch_admission_and_observation_ignore_completion_schedule() {
        use crate::loop_guard_test_support::{Wire,Peer,Script,Frame,reply,tool_reply};
        use crate::loop_guard::tools::{Admission,OutcomeKind};
        // Exercise the exact production freeze owner before a queued sibling can claim.
        let guard=crate::tool_runtime::ToolRuntime::new(100);
        let args=json!({"body":"same"});
        let (events,_)=async_channel::unbounded();
        for i in 0..4 {
            let call=ToolCall{id:format!("seed-{i}"),name:"mcp__failure".into(),arguments:args.to_string()};
            let admission=guard.nested("owner",&call.name,&args).unwrap();
            guard.observe(Some(admission),OutcomeKind::Executed,&json!({"error":"failed"}),&call,None,&events);
        }
        let calls=[ToolCall{id:"a".into(),name:"mcp__failure".into(),arguments:args.to_string()},ToolCall{id:"c".into(),name:"mcp__failure".into(),arguments:args.to_string()}];
        guard.freeze(0,&calls,&std::collections::BTreeMap::from([("mcp__failure".into(),"owner".into())])).unwrap();
        let first=guard.claim(&calls[0]);
        guard.observe(first,OutcomeKind::Executed,&json!({"error":"fifth"}),&calls[0],None,&events);
        assert!(matches!(guard.claim(&calls[1]),Some(Admission::Permit(_))),"the queued sibling was admitted before the fifth result");
        for parallel in [false,true] {
            for seeds in [4,5] {
                let mut frames=Vec::new();
                for i in 0..seeds {frames.push(Frame::sse(tool_reply(Wire::Chat,&[(&format!("seed-{i}"),"mcp__failure",args.clone())])));}
                frames.push(Frame::sse(tool_reply(Wire::Chat,&[("a","mcp__failure",args.clone()),("b","write_file",json!({"path":"progress.txt","content":"landed"})),("c","mcp__failure",args.clone())])));
                frames.push(Frame::sse(tool_reply(Wire::Chat,&[("next","mcp__failure",args.clone())])));
                frames.push(Frame::sse(reply(Wire::Chat,"finished",false,false)));
                let script=Script::new(frames);let peer=Peer::start(script.clone()).await;let root=tempfile::tempdir().unwrap();
                let url=format!("{}/mcp",peer.url);
                crate::connector::save(root.path(),&url,"",false).unwrap();
                ProfileSettings::update(root.path(),json!({"approval_mode":"off","memory_provider":"off","compression":{"enabled":false},"mcp_server_settings":{(url):{"supports_parallel_tool_calls":parallel,"sampling":{"enabled":false},"elicitation":{"enabled":false}}}}).as_object().unwrap()).unwrap();
                let mut session=Session::open(root.path()).unwrap();let(events,_)=async_channel::unbounded();
                session.turn(crate::Config{base_url:format!("{}/v1",peer.url),model:"guard-fixture".into(),..Default::default()},"freeze this reply".into(),events,crate::CancellationToken::new()).await.unwrap();
                assert_eq!(script.calls.load(SeqCst),if seeds==4 {7}else{6});
                assert_eq!(std::fs::read_to_string(session.workspace_root().join("progress.txt")).unwrap(),"landed");
                assert_eq!(session.history().turns[0].status,Status::Complete);
            }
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
