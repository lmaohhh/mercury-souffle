use super::*;
use support::{Frame,loops,reply,tool_reply};
use mercury_engine::{Entry,Status};

#[tokio::test]
async fn looped_partial_does_not_retry_continue_or_fallback() {
    for wire in Wire::ALL {
        for reasoning in [false,true] {
            let script=Script::new(vec![Frame::sse(reply(wire,&loops(),reasoning,false))]);
            let peer=Peer::start(script.clone()).await;
            let secondary=Script::new(vec![Frame::sse(reply(wire,"secondary healthy",false,false))]);
            let backup=Peer::start(secondary.clone()).await;
            let root=tempfile::tempdir().unwrap();profile(root.path());fallback(root.path(),&backup,wire);
            let mut session=Session::open(root.path()).unwrap();
            run(&mut session,config(&peer,wire)).await;
            let turn=&session.history().turns[0];
            assert!(matches!(&turn.status,Status::Failed(_)));
            assert!(turn.guards.guard_output.is_some());
            assert_eq!(script.sends(),1);
            assert_eq!(secondary.sends(),0,"available fallback must not receive degenerate output");
            assert!(!turn.accepted_view().entries.iter().any(|e|matches!(e,Entry::Assistant{calls,..} if !calls.is_empty())));
            let failed=turn.clone();
            let control=tempfile::tempdir().unwrap();profile(control.path());fallback(control.path(),&backup,wire);
            script.push(Frame::json(json!({"error":{"type":"authentication_error","message":"synthetic pre-output rejection"}})).status(401));
            let mut recoverable=Session::open(control.path()).unwrap();
            run(&mut recoverable,config(&peer,wire)).await;
            assert_eq!(recoverable.history().turns[0].status,Status::Complete);
            assert_eq!(recoverable.history().turns[0].model,"guard-secondary");
            assert!(recoverable.history().turns[0].guards.guard_output.is_none());
            assert_eq!(script.sends(),2,"one rejected-output send and one pre-output control; no continuation");
            assert_eq!(secondary.sends(),1,"the same secondary must be genuinely reachable");
            assert_route(&script,wire,"guard-fixture",2);
            assert_route(&secondary,wire,"guard-secondary",1);
            assert_eq!(session.history().turns[0],failed);
        }
    }
}
#[tokio::test]
async fn loop_stop_preserves_prior_turns_memory_and_useful_prefix() {
    let prior="Old requested quotation. ".repeat(800);
    let prefix="Useful acknowledged current prefix.\n";
    let partial=format!("data: {}\n\n",json!({"choices":[{"index":0,"delta":{"content":prefix}}]}));
    let script=Script::new(vec![Frame::sse(tool_reply(Wire::Chat,&[("write","write_file",json!({"path":"landed.txt","content":"landed-once"}))])),Frame::sse(partial+&reply(Wire::Chat,&loops(),false,false)),Frame::sse(reply(Wire::Chat,"next",false,false))]);
    let peer=Peer::start(script.clone()).await;
    let root=tempfile::tempdir().unwrap();profile(root.path());
    std::fs::write(root.path().join("SOUL.md"),"Synthetic soul").unwrap();
    std::fs::create_dir(root.path().join("memories")).unwrap();
    std::fs::write(root.path().join("memories/MEMORY.md"),"Synthetic memory").unwrap();
    std::fs::write(root.path().join("memories/USER.md"),"Synthetic user").unwrap();
    let mut session=Session::open(root.path()).unwrap();
    session.record_turn(serde_json::from_value(json!({"prompt":"older synthetic prompt","model":"fixture","entries":[{"role":"assistant","text":prior,"calls":[]}],"status":{"state":"complete"}})).unwrap()).unwrap();
    let old=session.history().turns[0].clone();
    run(&mut session,config(&peer,Wire::Chat)).await;
    let raw=session.history().clone();
    assert_eq!(raw.turns[0],old);
    assert!(raw.turns[1].accepted_view().entries.iter().any(|e|matches!(e,Entry::Assistant{text,..} if text.contains(prefix))));
    assert_eq!(std::fs::read_to_string(root.path().join("workspace/landed.txt")).unwrap(),"landed-once");
    drop(session);
    let mut reopened=Session::open(root.path()).unwrap();
    assert_eq!(reopened.history(),&raw);
    run(&mut reopened,config(&peer,Wire::Chat)).await;
    let request=script.requests.lock().unwrap().last().unwrap().to_string();
    assert!(request.contains(prefix.trim()));assert!(!request.contains("I will re-check"));
    for (name,expected) in [("SOUL.md","Synthetic soul"),("memories/MEMORY.md","Synthetic memory"),("memories/USER.md","Synthetic user")] {assert_eq!(std::fs::read_to_string(root.path().join(name)).unwrap(),expected);}
}
#[tokio::test]
async fn cancelled_partial_is_safe_and_next_turn_is_fresh() {
    for repeated in [false,true] {
        let prefix="Useful prefix.\n";
        let tail=if repeated {"same repeated tail\n".repeat(80)}else{"ordinary incomplete response".into()};
        let text=prefix.to_owned()+&tail;
        let body=format!("data: {}\n\n",json!({"choices":[{"index":0,"delta":{"content":text}}]}));
        let script=Script::new(vec![Frame::sse(body).held(),Frame::sse(reply(Wire::Chat,"new turn",false,false))]);
        let peer=Peer::start(script.clone()).await;let root=tempfile::tempdir().unwrap();profile(root.path());
        let mut session=Session::open(root.path()).unwrap();let cancel=CancellationToken::new();let stop=cancel.clone();
        let (events,inbox)=async_channel::unbounded();
        // Borrow the receiver so completing this controller cannot close the turn's event sink.
        let controller=async {while let Ok(event)=inbox.recv().await {if matches!(event,Event::Text(ref s) if s.contains(prefix)) {stop.cancel();break;}}};
        let (outcome,())=tokio::join!(session.turn(config(&peer,Wire::Chat),"cancel fixture".into(),events,cancel),controller);outcome.unwrap();
        assert_eq!(session.history().turns[0].status,Status::Interrupted);
        assert_eq!(session.history().turns[0].guards.guard_output.is_some(),repeated);
        run(&mut session,config(&peer,Wire::Chat)).await;
        assert_eq!(session.history().turns[1].status,Status::Complete);
        let sent=script.requests.lock().unwrap().last().unwrap().to_string();
        assert_eq!(sent.contains("same repeated tail"),false);assert!(sent.contains("Useful prefix"));
    }
}
