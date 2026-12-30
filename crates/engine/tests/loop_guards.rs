#[path="loop_guards/support/mod.rs"]
mod support;
#[path="loop_guards/output.rs"]
mod output;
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
    tokio::time::timeout(std::time::Duration::from_secs(30),session.turn(config,"Independent fixture request".into(),events,CancellationToken::new())).await.expect("turn deadline").unwrap();
    std::iter::from_fn(||inbox.try_recv().ok()).collect()
}
