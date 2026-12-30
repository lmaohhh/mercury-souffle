use super::*;
use support::{Frame,reply,tool_reply};
use mercury_engine::{Entry,Status};
#[tokio::test]
async fn batch_cancellation_preserves_only_confirmed_results() {
    let mut frames=Vec::new();
    for i in 0..5 {frames.push(Frame::sse(tool_reply(Wire::Chat,&[(&format!("confirmed-{i}"),"mcp__effect",json!({"body":"same"}))])));}
    frames.push(Frame::sse(tool_reply(Wire::Chat,&[("refused","mcp__effect",json!({"body":"same"})),("pending","mcp__blocked",json!({}))])));
    frames.push(Frame::sse(reply(Wire::Chat,"new generation",false,false)));
    let script=Script::new(frames);let peer=Peer::start(script.clone()).await;let root=tempfile::tempdir().unwrap();profile(root.path());mcp(root.path(),&peer,true);
    // Keep the event consumer alive through cancellation and terminal publication.
    let mut session=Session::open(root.path()).unwrap();let cancel=CancellationToken::new();let stop=cancel.clone();let(events,_inbox)=async_channel::unbounded();
    let pending=script.started.notified();
    let control=async {pending.await;stop.cancel();Ok::<(),anyhow::Error>(())};
    // An early turn error must not leave the controller waiting for an unstarted peer.
    tokio::try_join!(session.turn(config(&peer,Wire::Chat),"retain confirmations".into(),events,cancel),control).unwrap();
    let turn=&session.history().turns[0];assert_eq!(turn.status,Status::Interrupted);
    let results:Vec<_>=turn.entries.iter().filter_map(|e|if let Entry::Tool{id,approved,result,..}=e{Some((id,*approved,result))}else{None}).collect();
    for i in 0..5 {let id=format!("confirmed-{i}");assert!(results.iter().any(|(key,approved,text)|**key==id&&*approved&&text.contains("comment_id")));}
    assert!(results.iter().any(|(id,approved,result)|id.as_str()=="refused"&&!*approved&&result.contains("tool_loop_refused")));
    assert!(results.iter().any(|(id,approved,result)|id.as_str()=="pending"&&!*approved&&result.contains("unconfirmed")));
    assert_eq!(script.effects.lock().unwrap().len(),5);
    let history=session.history().clone();drop(session);script.release.add_permits(1);
    let mut reopened=Session::open(root.path()).unwrap();assert_eq!(reopened.history(),&history);
    run(&mut reopened,config(&peer,Wire::Chat)).await;assert_eq!(script.sends(),7);
}

fn owned_results(turn:&mercury_engine::Turn,call_count:usize)->Vec<(&str,bool,&str)> {
    let owner=turn.entries.iter().position(|entry|matches!(entry,Entry::Assistant{calls,..} if calls.len()==call_count)).expect("owning assistant reply");
    turn.entries[owner+1..].iter().take_while(|entry|!matches!(entry,Entry::Assistant{..})).filter_map(|entry|match entry {
        Entry::Tool{id,approved,result,..}=>Some((id.as_str(),*approved,result.as_str())),_=>None,
    }).collect()
}

#[tokio::test]
async fn cancelled_current_batch_keeps_reused_id_completion_and_unstarted_slots() {
    use std::sync::atomic::Ordering::SeqCst;
    // Stay below the native eight-call reply cap. Select a genuine parallel MCP
    // batch, then exercise its native serial fallback so a later slot is NotStarted.
    let ids=["reused","sibling-1","sibling-2"];
    let calls=[("reused","mcp__effect",json!({"body":"current-batch"})),
        ("sibling-1","mcp__blocked",json!({"body":"sibling-1"})),
        ("sibling-2","mcp__blocked",json!({"body":"sibling-2"}))];
    let script=Script::new(vec![
        Frame::sse(tool_reply(Wire::Chat,&[("reused","mcp__effect",json!({"body":"earlier-reply"}))])),
        Frame::sse(tool_reply(Wire::Chat,&calls)),
        Frame::sse(tool_reply(Wire::Chat,&[("fresh","mcp__effect",json!({"body":"replacement-generation"}))])),
        Frame::sse(reply(Wire::Chat,"replacement done",false,false)),
    ]);
    let completed=script.gate_body("current-batch");let blocked=script.gate_body("sibling-1");let replacement=script.gate_body("replacement-generation");
    let peer=Peer::start(script.clone()).await;let root=tempfile::tempdir().unwrap();profile(root.path());mcp(root.path(),&peer,true);
    mercury_engine::settings::ProfileSettings::update(root.path(),json!({"approval_mode":"manual"}).as_object().unwrap()).unwrap();
    let mut session=Session::open(root.path()).unwrap();let cancel=CancellationToken::new();let stop=cancel.clone();let(events,inbox)=async_channel::unbounded();
    let control=async {
        for (index,id) in ["reused","reused","sibling-1","sibling-2"].into_iter().enumerate() {
            let(call,answer)=loop {if let Event::Approval{call,answer,..}=inbox.recv().await.expect("approval channel closed") {break (call,answer);}};
            assert_eq!(call.id,id);
            if index>0 {assert_eq!(script.calls.load(SeqCst),1,"batch approvals precede all current dispatch");}
            if index==3 {
                let url=format!("{}/mcp",peer.url);
                mercury_engine::settings::ProfileSettings::update(root.path(),json!({"mcp_server_settings":{(url):{"supports_parallel_tool_calls":false,"sampling":{"enabled":false},"elicitation":{"enabled":false}}}}).as_object().unwrap()).unwrap();
            }
            answer.send(true).await.unwrap();
        }
        completed.entered().await;completed.release.add_permits(1);
        // In the native serial fallback, dispatch of sibling-1 occurs only after
        // journal_complete stored the owning current-batch reused-ID result.
        blocked.entered().await;stop.cancel();
    };
    let(result,())=tokio::time::timeout(std::time::Duration::from_secs(30),async {
        tokio::join!(session.turn(config(&peer,Wire::Chat),"cancel the current MCP batch".into(),events,cancel),control)
    }).await.expect("cancelled batch deadline");result.unwrap();
    let turn=&session.history().turns[0];assert_eq!(turn.status,Status::Interrupted);
    let earlier=owned_results(turn,1);let current=owned_results(turn,3);
    assert_eq!(earlier.len(),1);assert_eq!(current.len(),3);
    assert_eq!(current.iter().map(|(id,_,_)|*id).collect::<Vec<_>>(),ids);
    let earlier_raw=json!({"ok":true,"comment_id":0,"created_at":0}).to_string();
    let completed_raw=json!({"ok":true,"comment_id":1,"created_at":1}).to_string();
    assert_eq!(earlier[0],("reused",true,earlier_raw.as_str()));
    assert_eq!(current[0],("reused",true,completed_raw.as_str()),"an earlier reply's ID must not suppress this known result");
    assert!(!current[1].1);
    let unknown:serde_json::Value=serde_json::from_str(current[1].2).unwrap();assert_eq!(unknown["code"],"tool_effect_unconfirmed");assert_eq!(unknown["status"],"unknown");
    assert!(!current[2].1);
    assert_eq!(serde_json::from_str::<serde_json::Value>(current[2].2).unwrap(),json!({"status":"not_run","message":"The turn stopped before dispatch."}));
    assert_eq!(script.calls.load(SeqCst),3);assert_eq!(script.effects.lock().unwrap().len(),2);
    assert_eq!(replacement.started.available_permits(),0);
    let raw=session.history().clone();drop(session);
    profile(root.path());let mut reopened=Session::open(root.path()).unwrap();assert_eq!(reopened.history(),&raw);
    let late=async {replacement.entered().await;blocked.release.add_permits(1);blocked.finished().await;replacement.release.add_permits(1);};
    let(_,())=tokio::join!(run(&mut reopened,config(&peer,Wire::Chat)),late);
    assert_eq!(reopened.history().turns[0],raw.turns[0],"late replies cannot replace durable unknown or completed results");
    assert_eq!(reopened.history().turns[1].status,Status::Complete);
    assert_eq!(script.calls.load(SeqCst),4);assert_eq!(script.effects.lock().unwrap().len(),4);
    assert!(!script.effects.lock().unwrap().iter().any(|row|row["params"]["arguments"]["body"]=="sibling-2"),"NotStarted is never replayed");
    let requests=script.requests.lock().unwrap();assert_eq!(requests.len(),4);
    let messages=requests[2]["body"]["messages"].as_array().unwrap();
    let reused:Vec<_>=messages.iter().filter(|message|message["role"]=="tool"&&message["tool_call_id"]=="reused").map(|message|message["content"].as_str().unwrap()).collect();
    assert_eq!(reused,[earlier_raw.as_str(),completed_raw.as_str()],"replay must preserve both owning replies' raw results");
    let owner=messages.iter().position(|message|message["tool_calls"].as_array().is_some_and(|calls|calls.len()==3)).unwrap();
    let replayed:Vec<_>=messages[owner+1..owner+4].iter().map(|message|(message["tool_call_id"].as_str().unwrap(),message["content"].as_str().unwrap())).collect();
    assert_eq!(replayed,owned_results(&raw.turns[0],3).iter().map(|(id,_,text)|(*id,*text)).collect::<Vec<_>>());
}
