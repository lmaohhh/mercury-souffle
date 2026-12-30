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
    let mut session=Session::open(root.path()).unwrap();let cancel=CancellationToken::new();let stop=cancel.clone();let(events,_)=async_channel::unbounded();
    let pending=script.started.notified();
    let control=async {pending.await;stop.cancel();};
    let(result,())=tokio::join!(session.turn(config(&peer,Wire::Chat),"retain confirmations".into(),events,cancel),control);result.unwrap();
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
