use super::*;
use support::{Frame,reply,tool_reply};
use mercury_engine::{Entry,Status,loop_guard::{GuardCode,GuardAction}};

pub async fn repetitions(name:&str) {
    let mut frames=Vec::new();
    for i in 0..6 {frames.push(Frame::sse(tool_reply(Wire::Chat,&[(&format!("call-{i}"),name,json!({"body":"same"}))])));}
    frames.push(Frame::sse(tool_reply(Wire::Chat,&[("different",name,json!({"body":"changed"}))])));
    frames.push(Frame::sse(reply(Wire::Chat,"finished",false,false)));
    let script=Script::new(frames);let peer=Peer::start(script.clone()).await;
    let root=tempfile::tempdir().unwrap();profile(root.path());mcp(root.path(),&peer,false);
    let mut session=Session::open(root.path()).unwrap();let events=run(&mut session,config(&peer,Wire::Chat)).await;
    let turn=&session.history().turns[0];assert_eq!(turn.status,Status::Complete);
    assert_eq!(script.calls.load(std::sync::atomic::Ordering::SeqCst),6,"five repeated executions plus changed approach");
    let effect=script.effects.lock().unwrap();assert_eq!(effect.len(),6);assert_eq!(effect.iter().filter(|row|row["params"]["arguments"]["body"]=="same").count(),5);
    let results:Vec<_>=turn.entries.iter().filter_map(|e|if let Entry::Tool{id,approved,result,..}=e{Some((id,*approved,result))}else{None}).collect();
    assert_eq!(results.len(),7);assert_eq!((results[5].0.as_str(),results[5].1),("call-5",false));
    assert!(results[5].2.contains("tool_loop_refused"));
    let code=if name.ends_with("failure") {GuardCode::ExactFailure}else{GuardCode::RepeatedEffect};
    assert!(turn.guards.guard_receipts.iter().any(|r|r.code==code&&r.action==GuardAction::Warn));
    assert!(events.iter().any(|e|matches!(e,Event::LoopGuard(r) if r.tool_call_id.as_deref()==Some("call-5")&&r.action==GuardAction::RefuseAction)));
    let raw=turn.clone();drop(effect);drop(session);
    let reopened=Session::open(root.path()).unwrap();assert_eq!(reopened.history().turns[0],raw);
}
#[tokio::test]
async fn direct_refusal_answers_call_and_allows_a_new_approach() {
    repetitions("mcp__failure").await;
    let mut frames=Vec::new();for i in 0..6 {frames.push(Frame::sse(tool_reply(Wire::Chat,&[(&format!("read-{i}"),"read_file",json!({"path":"evidence.txt"}))])));}
    frames.push(Frame::sse(reply(Wire::Chat,"done",false,false)));
    let script=Script::new(frames);let peer=Peer::start(script).await;let root=tempfile::tempdir().unwrap();profile(root.path());
    let mut session=Session::open(root.path()).unwrap();std::fs::write(session.workspace_root().join("evidence.txt"),"fixed evidence").unwrap();
    run(&mut session,config(&peer,Wire::Chat)).await;
    assert!(session.history().turns[0].guards.guard_receipts.iter().any(|r|r.code==GuardCode::UnchangedRead&&r.action==GuardAction::RefuseAction));
}
#[tokio::test]
async fn side_effect_refusal_never_executes_a_sixth_effect() {repetitions("mcp__effect").await;}
