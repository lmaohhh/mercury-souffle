use super::*;
use support::{Frame,reply,tool_reply};
use mercury_engine::{Entry,Status,loop_guard::{GuardAction,GuardCode}};

fn read(id:&str,path:&str)->Frame {Frame::sse(tool_reply(Wire::Chat,&[(id,"read_file",json!({"path":path,"offset":1,"limit":2000}))]))}
fn cell(id:&str,source:&str,reset:bool)->Frame {Frame::sse(tool_reply(Wire::Chat,&[(id,"execute_code",json!({"code":source,"reset":reset}))]))}
fn kernel_session(root:&std::path::Path)->Session {
    profile(root);let mut session=Session::open(root).unwrap();session.enable_local_processes("guard-fixture").unwrap();
    std::fs::write(session.workspace_root().join("evidence.txt"),"unchanged fixture").unwrap();
    std::fs::write(session.workspace_root().join("other.txt"),"other fixture").unwrap();session
}
fn assert_cells_ran(turn:&mercury_engine::Turn) {
    for entry in &turn.entries {
        if let Entry::Tool{name,result,..}=entry {if name=="execute_code" {
            let value:serde_json::Value=serde_json::from_str(result).expect("unclipped cell result");
            assert_eq!(value["status"],"success","runtime/host failure is a blocker, never a skipped test: {result}");
        }}
    }
}
#[tokio::test]
async fn direct_and_nested_helpers_share_one_turn_guard() {
    let frames=vec![read("d1","evidence.txt"),read("d2","evidence.txt"),read("d3","evidence.txt"),cell("c1","from hermes_tools import read_file\nread_file('evidence.txt')",false),cell("c2","read_file('evidence.txt')",false),cell("c3","print(read_file('evidence.txt'))\nprint(read_file('other.txt'))",false),Frame::sse(reply(Wire::Chat,"done",false,false))];
    let script=Script::new(frames);let peer=Peer::start(script).await;let root=tempfile::tempdir().unwrap();let mut session=kernel_session(root.path());
    run(&mut session,config(&peer,Wire::Chat)).await;
    let turn=&session.history().turns[0];assert_eq!(turn.status,Status::Complete);assert_cells_ran(turn);
    assert!(turn.guards.guard_receipts.iter().any(|r|r.code==GuardCode::UnchangedRead&&r.action==GuardAction::RefuseAction&&r.parent_tool_call_id.as_deref()==Some("c3")));
    let result=turn.entries.iter().find_map(|e|match e {Entry::Tool{id,result,..} if id=="c3"=>Some(result),_=>None}).unwrap();
    assert!(result.contains("tool_loop_refused"));assert!(result.contains("other fixture"));
}
#[tokio::test]
async fn outer_success_and_cell_reset_cannot_erase_nested_refusals() {
    let frames=vec![cell("loop","from hermes_tools import read_file\nsentinel='survived'\nfor i in range(8):\n    try: read_file('evidence.txt')\n    except Exception: pass",false),cell("sentinel","print(sentinel)\nprint(read_file('evidence.txt'))",false),cell("reset","from hermes_tools import read_file\nprint(read_file('evidence.txt'))\nprint(read_file('other.txt'))",true),Frame::sse(reply(Wire::Chat,"done",false,false))];
    let script=Script::new(frames);let peer=Peer::start(script).await;let root=tempfile::tempdir().unwrap();let mut session=kernel_session(root.path());run(&mut session,config(&peer,Wire::Chat)).await;
    let turn=&session.history().turns[0];assert_cells_ran(turn);
    for id in ["sentinel","reset"] {assert!(turn.guards.guard_receipts.iter().any(|r|r.parent_tool_call_id.as_deref()==Some(id)&&r.action==GuardAction::RefuseAction));}
    assert!(turn.entries.iter().any(|e|matches!(e,Entry::Tool{id,result,..} if id=="sentinel"&&result.contains("survived"))));
}
#[tokio::test]
async fn nested_cancellation_and_new_turn_are_generation_scoped() {
    let frames=vec![cell("old","from hermes_tools import read_file\nfor i in range(8): read_file('evidence.txt')",false),cell("wait","from hermes_tools import terminal\nterminal('echo forbidden')",false),cell("new","from hermes_tools import read_file\nprint(read_file('evidence.txt'))",false),Frame::sse(reply(Wire::Chat,"new done",false,false))];
    let script=Script::new(frames);let peer=Peer::start(script).await;let root=tempfile::tempdir().unwrap();let mut session=kernel_session(root.path());
    mercury_engine::settings::ProfileSettings::update(root.path(),json!({"approval_mode":"manual"}).as_object().unwrap()).unwrap();
    let cancel=CancellationToken::new();let stop=cancel.clone();let(events,inbox)=async_channel::unbounded();
    let control=async move {while let Ok(event)=inbox.recv().await {if let Event::Approval{call,answer,..}=event {if call.name=="terminal" {stop.cancel();break;}answer.send(true).await.unwrap();}}};
    let(result,())=tokio::join!(session.turn(config(&peer,Wire::Chat),"cancel nested approval".into(),events,cancel),control);result.unwrap();
    assert_eq!(session.history().turns[0].status,Status::Interrupted);
    profile(root.path());run(&mut session,config(&peer,Wire::Chat)).await;
    let turn=&session.history().turns[1];assert_eq!(turn.status,Status::Complete);assert_cells_ran(turn);
    assert!(turn.guards.guard_receipts.is_empty());
}

#[tokio::test]
async fn nested_first_five_reads_refuse_the_direct_sixth_but_not_another_file() {
    let script=Script::new(vec![
        cell("nested-five","from hermes_tools import read_file\nfor _ in range(5): read_file('evidence.txt')\nprint('five native helpers completed')",false),
        read("direct-sixth","evidence.txt"),read("different","other.txt"),
        Frame::sse(reply(Wire::Chat,"done",false,false)),
    ]);
    let peer=Peer::start(script.clone()).await;let root=tempfile::tempdir().unwrap();let mut session=kernel_session(root.path());
    run(&mut session,config(&peer,Wire::Chat)).await;let turn=&session.history().turns[0];assert_eq!(turn.status,Status::Complete);assert_cells_ran(turn);
    let nested=turn.entries.iter().find_map(|entry|match entry {Entry::Tool{id,result,..} if id=="nested-five"=>Some(result),_=>None}).unwrap();
    let value:serde_json::Value=serde_json::from_str(nested).unwrap();assert_eq!(value["tool_calls_made"],5);assert!(value["output"].as_str().unwrap().contains("five native helpers completed"));
    assert!(turn.guards.guard_receipts.iter().any(|r|r.parent_tool_call_id.as_deref()==Some("nested-five")&&r.helper_ordinal==Some(2)&&r.code==GuardCode::UnchangedRead&&r.action==GuardAction::Warn&&r.observed==2));
    assert!(turn.guards.guard_receipts.iter().any(|r|r.tool_call_id.as_deref()==Some("direct-sixth")&&r.parent_tool_call_id.is_none()&&r.code==GuardCode::UnchangedRead&&r.action==GuardAction::RefuseAction));
    assert!(turn.entries.iter().any(|entry|matches!(entry,Entry::Tool{id,approved:false,result,..} if id=="direct-sixth"&&result.contains("tool_loop_refused"))));
    assert!(turn.entries.iter().any(|entry|matches!(entry,Entry::Tool{id,approved:true,result,..} if id=="different"&&result.contains("other fixture")&&!result.contains("tool_loop_refused"))));
    assert_eq!(script.sends(),4);
}

#[tokio::test]
async fn a_warned_read_file_keeps_the_generated_helpers_content_field() {
    let code="from hermes_tools import read_file\nfirst=read_file('evidence.txt')\nsecond=read_file('evidence.txt')\nassert first['content'] == second['content']\nassert 'unchanged fixture' in second['content']\nprint('native-content-contract-preserved')\nprint(second['content'])";
    let script=Script::new(vec![cell("content",code,false),Frame::sse(reply(Wire::Chat,"done",false,false))]);
    let peer=Peer::start(script.clone()).await;let root=tempfile::tempdir().unwrap();let mut session=kernel_session(root.path());
    run(&mut session,config(&peer,Wire::Chat)).await;let turn=&session.history().turns[0];assert_eq!(turn.status,Status::Complete);assert_cells_ran(turn);
    let result=turn.entries.iter().find_map(|entry|match entry {Entry::Tool{id,result,..} if id=="content"=>Some(result),_=>None}).unwrap();
    let value:serde_json::Value=serde_json::from_str(result).unwrap();assert_eq!(value["tool_calls_made"],2);assert!(value["output"].as_str().unwrap().contains("native-content-contract-preserved"));
    let warnings:Vec<_>=turn.guards.guard_receipts.iter().filter(|r|r.parent_tool_call_id.as_deref()==Some("content")&&r.code==GuardCode::UnchangedRead).collect();
    assert_eq!(warnings.len(),1);assert_eq!(warnings[0].action,GuardAction::Warn);assert_eq!(warnings[0].helper_ordinal,Some(2));assert_eq!(warnings[0].observed,2);
    assert_eq!(script.sends(),2);
}

#[tokio::test]
async fn a_nested_helper_cannot_spend_the_frozen_direct_siblings_progress_credit() {
    let args=json!({"path":"missing.txt","offset":1,"limit":2000});let mut frames=Vec::new();
    for i in 0..5 {frames.push(Frame::sse(tool_reply(Wire::Chat,&[(&format!("failed-{i}"),"read_file",args.clone())])));}
    frames.push(Frame::sse(tool_reply(Wire::Chat,&[("progress","write_file",json!({"path":"progress.txt","content":"landed"}))])));
    frames.push(Frame::sse(tool_reply(Wire::Chat,&[
        ("nested","execute_code",json!({"code":"from hermes_tools import read_file\nprint(read_file('missing.txt'))\nprint('helper-returned')","reset":false})),
        ("reserved-direct","read_file",args.clone()),
    ])));
    frames.push(Frame::sse(tool_reply(Wire::Chat,&[("after-credit","read_file",args)])));
    frames.push(Frame::sse(reply(Wire::Chat,"done",false,false)));
    let script=Script::new(frames);let peer=Peer::start(script.clone()).await;let root=tempfile::tempdir().unwrap();let mut session=kernel_session(root.path());
    run(&mut session,config(&peer,Wire::Chat)).await;let turn=&session.history().turns[0];assert_eq!(turn.status,Status::Complete);assert_cells_ran(turn);
    for i in 0..5 {let id=format!("failed-{i}");assert!(turn.entries.iter().any(|entry|matches!(entry,Entry::Tool{id:key,approved:true,result,..} if key==&id&&result.contains("error")&&!result.contains("tool_loop_refused"))));}
    assert!(turn.guards.guard_receipts.iter().any(|r|r.parent_tool_call_id.as_deref()==Some("nested")&&r.helper_ordinal==Some(1)&&r.code==GuardCode::ExactFailure&&r.action==GuardAction::RefuseAction));
    assert!(turn.entries.iter().any(|entry|matches!(entry,Entry::Tool{id,approved:true,result,..} if id=="nested"&&result.contains("tool_loop_refused")&&result.contains("helper-returned"))));
    assert!(turn.entries.iter().any(|entry|matches!(entry,Entry::Tool{id,approved:true,result,..} if id=="reserved-direct"&&result.contains("error")&&!result.contains("tool_loop_refused"))));
    let refusal=turn.guards.guard_receipts.iter().find(|r|r.tool_call_id.as_deref()==Some("after-credit")&&r.action==GuardAction::RefuseAction).unwrap();
    assert_eq!(refusal.code,GuardCode::ExactFailure);assert_eq!(refusal.observed,6);
    assert_eq!(std::fs::read_to_string(session.workspace_root().join("progress.txt")).unwrap(),"landed");assert_eq!(script.sends(),9);
}

#[tokio::test]
async fn caught_nested_executed_failures_still_saturate_the_native_leaf() {
    let code="from hermes_tools import read_file\nerrors=0\nrefusals=0\nfor _ in range(8):\n    result=read_file('missing.txt')\n    if result.get('code') == 'tool_loop_refused':\n        refusals += 1\n    else:\n        try:\n            raise RuntimeError(result['error'])\n        except RuntimeError:\n            errors += 1\nassert (errors, refusals) == (5, 3)\nprint('caught-five-errors-and-three-refusals')";
    let script=Script::new(vec![cell("caught",code,false),Frame::sse(reply(Wire::Chat,"done",false,false))]);
    let peer=Peer::start(script.clone()).await;let root=tempfile::tempdir().unwrap();let mut session=kernel_session(root.path());
    run(&mut session,config(&peer,Wire::Chat)).await;let turn=&session.history().turns[0];assert_eq!(turn.status,Status::Complete);assert_cells_ran(turn);
    let result=turn.entries.iter().find_map(|entry|match entry {Entry::Tool{id,result,..} if id=="caught"=>Some(result),_=>None}).unwrap();
    let value:serde_json::Value=serde_json::from_str(result).unwrap();assert_eq!(value["tool_calls_made"],8);assert!(value["output"].as_str().unwrap().contains("caught-five-errors-and-three-refusals"));
    let ordinals:Vec<_>=turn.guards.guard_receipts.iter().filter(|r|r.parent_tool_call_id.as_deref()==Some("caught")&&r.action==GuardAction::RefuseAction).map(|r|r.helper_ordinal.unwrap()).collect();assert_eq!(ordinals,[6,7,8]);
    assert!(turn.guards.guard_receipts.iter().any(|r|r.parent_tool_call_id.as_deref()==Some("caught")&&r.helper_ordinal==Some(2)&&r.code==GuardCode::ExactFailure&&r.action==GuardAction::Warn));assert_eq!(script.sends(),2);
}

#[tokio::test]
async fn an_already_cancelled_session_dispatches_no_cell_and_the_next_turn_is_live() {
    let script=Script::new(vec![cell("live","from hermes_tools import write_file\nprint(write_file('cancel-control.txt', 'landed once'))",false),Frame::sse(reply(Wire::Chat,"done",false,false))]);
    let peer=Peer::start(script.clone()).await;let root=tempfile::tempdir().unwrap();let mut session=kernel_session(root.path());
    let cancel=CancellationToken::new();cancel.cancel();let(events,_)=async_channel::unbounded();
    tokio::time::timeout(std::time::Duration::from_secs(30),session.turn(config(&peer,Wire::Chat),"already cancelled".into(),events,cancel)).await.expect("cancelled entry deadline").unwrap();
    let stopped=session.history().turns[0].clone();assert_eq!(stopped.status,Status::Interrupted);assert!(stopped.entries.is_empty());assert!(stopped.guards.guard_receipts.is_empty());
    assert_eq!(script.sends(),0);assert_eq!(script.frames.lock().unwrap().len(),2);assert!(!session.workspace_root().join("cancel-control.txt").exists());
    run(&mut session,config(&peer,Wire::Chat)).await;let live=&session.history().turns[1];assert_eq!(live.status,Status::Complete);assert_cells_ran(live);assert!(live.guards.guard_receipts.is_empty());
    assert_eq!(session.history().turns[0],stopped);assert_eq!(std::fs::read_to_string(session.workspace_root().join("cancel-control.txt")).unwrap(),"landed once");assert_eq!(script.sends(),2);
}

#[tokio::test]
async fn a_landed_nested_write_earns_one_direct_failure_retry() {
    let args=json!({"path":"missing.txt","offset":1,"limit":2000});let mut frames=Vec::new();
    for i in 0..5 {frames.push(Frame::sse(tool_reply(Wire::Chat,&[(&format!("failed-{i}"),"read_file",args.clone())])));}
    frames.push(cell("nested-progress","from hermes_tools import write_file\nprint(write_file('nested-progress.txt', 'landed'))",false));
    frames.push(Frame::sse(tool_reply(Wire::Chat,&[("retry","read_file",args.clone())])));
    frames.push(Frame::sse(tool_reply(Wire::Chat,&[("no-second-credit","read_file",args)])));
    frames.push(Frame::sse(reply(Wire::Chat,"done",false,false)));
    let script=Script::new(frames);let peer=Peer::start(script.clone()).await;let root=tempfile::tempdir().unwrap();let mut session=kernel_session(root.path());
    run(&mut session,config(&peer,Wire::Chat)).await;let turn=&session.history().turns[0];assert_eq!(turn.status,Status::Complete);assert_cells_ran(turn);
    assert_eq!(std::fs::read_to_string(session.workspace_root().join("nested-progress.txt")).unwrap(),"landed");
    let cell=turn.entries.iter().find_map(|entry|match entry {Entry::Tool{id,result,..} if id=="nested-progress"=>Some(result),_=>None}).unwrap();assert_eq!(serde_json::from_str::<serde_json::Value>(cell).unwrap()["tool_calls_made"],1);
    assert!(turn.entries.iter().any(|entry|matches!(entry,Entry::Tool{id,approved:true,result,..} if id=="retry"&&result.contains("error")&&!result.contains("tool_loop_refused"))));
    assert!(turn.entries.iter().any(|entry|matches!(entry,Entry::Tool{id,approved:false,result,..} if id=="no-second-credit"&&result.contains("tool_loop_refused"))));
    let refusal=turn.guards.guard_receipts.iter().find(|r|r.tool_call_id.as_deref()==Some("no-second-credit")&&r.action==GuardAction::RefuseAction).unwrap();assert_eq!(refusal.code,GuardCode::ExactFailure);assert_eq!(refusal.observed,6);assert_eq!(script.sends(),9);
}
