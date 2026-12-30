#[path="loop_guards/support/mod.rs"]
mod support;
#[path="loop_guards/output.rs"]
mod output;
#[path="loop_guards/capture.rs"]
mod capture;
#[path="loop_guards/lifecycle.rs"]
mod lifecycle;
#[path="loop_guards/tools.rs"]
mod tools;
#[path="loop_guards/batch.rs"]
mod batch;
#[path="loop_guards/nested.rs"]
mod nested;

use mercury_engine::{Config,EndpointProtocol,Session,Event,CancellationToken};
use support::{Peer,Wire,Script};
use serde_json::json;
fn config(peer:&Peer,wire:Wire)->Config {
    Config {base_url:format!("{}/v1",peer.url),model:"guard-fixture".into(),endpoint_protocol:Some(match wire {Wire::Chat=>EndpointProtocol::ChatCompletions,Wire::Messages=>EndpointProtocol::Messages,Wire::Responses=>EndpointProtocol::Responses}),..Default::default()}
}
fn profile(root:&std::path::Path) {
    mercury_engine::settings::ProfileSettings::update(root,json!({"approval_mode":"off","memory_provider":"off","compression":{"enabled":false},"max_turns":20}).as_object().unwrap()).unwrap();
}
fn mcp(root:&std::path::Path,peer:&Peer,parallel:bool) {
    let url=format!("{}/mcp",peer.url);
    mercury_engine::connector::save(root,&url,"",false).unwrap();
    mercury_engine::settings::ProfileSettings::update(root,json!({"mcp_server_settings":{(url):{"supports_parallel_tool_calls":parallel,"sampling":{"enabled":false},"elicitation":{"enabled":false}}}}).as_object().unwrap()).unwrap();
}
async fn run(session:&mut Session,config:Config)->Vec<Event> {
    let (events,inbox)=async_channel::unbounded();
    let result=tokio::time::timeout(std::time::Duration::from_secs(30),session.turn(config,"Independent fixture request".into(),events,CancellationToken::new())).await;
    if result.is_err() {
        eprintln!("[output-deadline] stage=turn-timeout turns={} buffered_events={}",session.history().turns.len(),inbox.len());
        while let Ok(event)=inbox.try_recv() { eprintln!("[output-deadline] timeout-event {}",output_deadline_event(&event)); }
    }
    result.expect("turn deadline").unwrap();
    std::iter::from_fn(||inbox.try_recv().ok()).collect()
}

fn output_deadline_event(event:&Event)->String {
    match event {
        Event::Snapshot(history)=>format!("snapshot turns={} entries={}",history.turns.len(),history.turns.last().map_or(0,|turn|turn.entries.len())),
        Event::Text(text)=>format!("text bytes={}",text.len()),
        Event::Correction{text}=>format!("correction bytes={}",text.len()),
        Event::LoopGuard(receipt)=>format!("loop-guard entry={} code={:?} channel={:?} keep={:?}",receipt.entry_index,receipt.code,receipt.channel,receipt.replay_keep_bytes),
        Event::Usage(_)=>"usage".into(),
        Event::Warning(_)=>"warning".into(),
        _=>"other".into(),
    }
}

fn fallback(root:&std::path::Path,peer:&Peer,wire:Wire) {
    let mut alternate=config(peer,wire);alternate.model="guard-secondary".into();
    let endpoint=mercury_engine::credentials::EndpointStore::open(&root.join("providers")).unwrap().save(Some("guard-secondary"),"Guard secondary",&alternate).unwrap();
    let patch=json!({"fallback_providers":[{"provider":format!("endpoint:{}",endpoint.id),"model":"guard-secondary"}]});
    mercury_engine::settings::ProfileSettings::update(root,patch.as_object().unwrap()).unwrap();
    assert!(mercury_engine::fallback::has_primary_fallbacks(root,&mercury_engine::settings::ProfileSettings::load(root).unwrap()));
}
fn assert_route(script:&Script,wire:Wire,model:&str,count:usize) {
    let requests=script.requests.lock().unwrap();
    assert_eq!(requests.len(),count);
    for sent in requests.iter() {
        assert_eq!(sent["path"],wire.path());
        assert_eq!(sent["body"]["model"],model);
        assert!(sent["body"].get("previous_response_id").is_none(),"no hidden continuation is permitted in these one-shot cases");
    }
}
