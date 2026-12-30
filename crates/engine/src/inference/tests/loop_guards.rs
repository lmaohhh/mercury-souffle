#[path = "loop_guards/structured_oracles.rs"]
mod structured_oracles;
use crate::{Config,EndpointProtocol,provider::Provider};
use serde_json::{Value,json};
use crate::loop_guard_test_support::{Wire,Peer,Script,Frame,loops,reply,tool_reply,json_reply};

fn config(base_url: impl Into<String>) -> Config {
    Config {
        kind: Default::default(),
        commandcode_env_zdr: None, endpoint_protocol: None,
        cliproxyapi: None,
        base_url: base_url.into(),
        model: "fixture-model".into(),
        api_key: String::new(),
    }
}

fn configured(peer: &Peer,wire: Wire) -> Provider {
    let mut config=config(format!("{}/v1",peer.url));
    config.endpoint_protocol=Some(match wire {Wire::Chat=>EndpointProtocol::ChatCompletions,Wire::Messages=>EndpointProtocol::Messages,Wire::Responses=>EndpointProtocol::Responses});
    Provider::new(config).unwrap()
}
fn structured_frame(wire:Wire,text:&str,call:Option<(&str,&str,Value)>) -> Frame {
    match wire {
        Wire::Responses=>Frame::sse(match call {Some(call)=>tool_reply(wire,&[call]),None=>reply(wire,text,false,true)}),
        _=>Frame::json(json_reply(wire,text,call)),
    }
}
#[tokio::test]
async fn structured_output_and_local_tool_loops_stop_without_replay() {
    for wire in Wire::ALL {
        let text=json!({"value":loops()}).to_string();
        let script=Script::new(vec![structured_frame(wire,&text,None)]);
        let peer=Peer::start(script.clone()).await;
        let error=configured(&peer,wire).complete_json("schema","input","fixture",&json!({"type":"object"})).await.unwrap_err();
        assert!(crate::loop_guard::output::is_loop(&error)); assert_eq!(script.sends(),1);
        let mut frames=Vec::new();
        for i in 0..7 { frames.push(structured_frame(wire,"",Some((&format!("id-{i}"),"measure",json!({"candidate":if i==6 {"changed"}else{"same"}}))))); }
        frames.push(structured_frame(wire,r#"{"ok":true}"#,None));
        let script=Script::new(frames);let peer=Peer::start(script.clone()).await;
        let secondary=Script::new(vec![structured_frame(wire,r#"{"ok":true}"#,None)]);
        let backup=Peer::start(secondary.clone()).await;
        let home=tempfile::tempdir().unwrap();
        let inference=structured_oracles::completion(home.path(),&peer,&backup,wire).await;
        let mut journal=Vec::new();
        let tool=crate::inference::StructuredTool{name:"measure",schema:&json!({"type":"object"}),max_results:7,max_input_bytes:1_048_576};
        let result=inference.complete_json_with_tool("system","input","result",&json!({"type":"object"}),tool,&mut |args|{
            journal.push(args.clone());Ok(if args["candidate"]=="same" {json!({"error":"native failure"})}else{json!({"ok":true})})
        }).await.unwrap();
        assert_eq!(result,json!({"ok":true}));
        assert_eq!(journal,vec![json!({"candidate":"same"}),json!({"candidate":"same"}),json!({"candidate":"same"}),json!({"candidate":"same"}),json!({"candidate":"same"}),json!({"candidate":"changed"})]);
        assert_eq!(script.sends(),8);
        assert_eq!(secondary.sends(),0,"structured callback job must never replay on fallback");
        structured_oracles::assert_results(wire,&script.requests.lock().unwrap());
    }
}
