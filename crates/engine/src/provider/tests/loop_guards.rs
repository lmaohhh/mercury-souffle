mod foreground_summary;
mod structured_oracles;

use super::*;
use crate::loop_guard_test_support::{Wire,Peer,Script,Frame,loops,prose,reply,tool_reply,json_reply};

fn configured(peer: &Peer,wire: Wire) -> Provider {
    let mut config=config(format!("{}/v1",peer.url));
    config.endpoint_protocol=Some(match wire {Wire::Chat=>EndpointProtocol::ChatCompletions,Wire::Messages=>EndpointProtocol::Messages,Wire::Responses=>EndpointProtocol::Responses});
    Provider::new(config).unwrap()
}
async fn channel_cases(wire:Wire) {
    for reasoning in [false,true] {
        for final_only in [false,true] {
            let script=Script::new(vec![Frame::sse(reply(wire,"Healthy 🧭",reasoning,final_only)),Frame::sse(reply(wire,&loops(),reasoning,final_only))]);
            let peer=Peer::start(script.clone()).await;
            let provider=configured(&peer,wire);
            let mut healthy=String::new();
            provider.stream(user_messages(),|delta|{healthy.push_str(delta);Ok(())}).await.unwrap();
            assert!(healthy.contains(if reasoning {"Done"} else {"Healthy"}));
            let error=provider.stream(user_messages(),|_|Ok(())).await.unwrap_err();
            assert!(crate::loop_guard::output::is_loop(&error),"{wire:?}: {error:#}");
            assert!(!can_fallback(&error));
            assert_eq!(script.sends(),2);
        }
    }
}
#[tokio::test]
async fn chat_content_and_reasoning_loops_stop_once() {
    channel_cases(Wire::Chat).await;
    let script=Script::new(vec![Frame::sse(format!("data: {}\n\n",json!({"choices":[{"index":0,"delta":{"reasoning_text":loops()},"finish_reason":"stop"}]})))]);
    let peer=Peer::start(script).await;
    let base=configured(&peer,Wire::Chat);
    let provider=Provider::new_with_options(base.config().clone(),crate::models::GenerationOptions{reasoning_field:Some("reasoning_text".into()),..Default::default()}).unwrap();
    let error=provider.stream(user_messages(),|_|Ok(())).await.unwrap_err();
    assert!(crate::loop_guard::output::is_loop(&error));
}
#[tokio::test]
async fn messages_text_and_thinking_loops_stop_once() { channel_cases(Wire::Messages).await; }
#[tokio::test]
async fn responses_delta_and_item_only_loops_stop_once() {
    channel_cases(Wire::Responses).await;
    let text="🧭".repeat(9000);
    let script=Script::new(vec![Frame::sse(reply(Wire::Responses,&text,false,false))]);
    let peer=Peer::start(script).await;
    let mut output=String::new();
    configured(&peer,Wire::Responses).stream(user_messages(),|s|{output.push_str(s);Ok(())}).await.unwrap();
    assert_eq!(output,text,"delta plus completed echo must count once");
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
#[tokio::test]
async fn repetition_drops_stream_and_attempt_watch_resets() {
    for wire in Wire::ALL {
        let (held,body)=Frame::sse(reply(wire,&loops(),false,false)).held_with_witness();
        let script=Script::new(vec![held,Frame::sse(reply(wire,&prose(1600),false,false)),Frame::sse(reply(wire,&"🧭".repeat(9000),false,false)),Frame::sse(reply(wire,&"🧭".repeat(9000),false,false))]);
        let peer=Peer::start(script.clone()).await;let provider=configured(&peer,wire);
        let error=tokio::time::timeout(std::time::Duration::from_secs(5),provider.stream(user_messages(),|_|Ok(()))).await.unwrap().unwrap_err();
        assert!(crate::loop_guard::output::is_loop(&error));
        assert_eq!(script.sends(),1);
        tokio::time::timeout(std::time::Duration::from_secs(5),body.dropped.acquire()).await.expect("the held first response must drop before healthy controls").unwrap().forget();
        assert_eq!(body.drops.load(std::sync::atomic::Ordering::SeqCst),1);
        assert_eq!(body.tail_reads.load(std::sync::atomic::Ordering::SeqCst),0);
        assert_eq!(script.closed.load(std::sync::atomic::Ordering::SeqCst),1);
        for _ in 0..3 {provider.stream(user_messages(),|_|Ok(())).await.unwrap();}
        assert_eq!(script.sends(),4);
        assert_eq!(body.drops.load(std::sync::atomic::Ordering::SeqCst),1);
        assert_eq!(body.tail_reads.load(std::sync::atomic::Ordering::SeqCst),0);
    }
}
