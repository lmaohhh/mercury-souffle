use super::*;
use support::{Frame,reply,tool_reply};
use mercury_engine::{Entry,Status,loop_guard::{GuardAction,GuardCode}};

fn read(id:&str,path:&str)->Frame {Frame::sse(tool_reply(Wire::Chat,&[(id,"read_file",json!({"path":path,"offset":1,"limit":2000}))]))}
fn cell(id:&str,source:&str,reset:bool)->Frame {Frame::sse(tool_reply(Wire::Chat,&[(id,"execute_code",json!({"code":source,"reset":reset}))]))}
fn kernel_session(root:&std::path::Path)->Session {
    profile(root);let mut session=Session::open(root).unwrap();session.enable_local_processes("guard-fixture").unwrap();
    std::fs::write(session.workspace_root().join("evidence.txt"),"unchanged fixture").unwrap();
    std::fs::write(session.workspace_root().join("other.txt"),"other fixture").unwrap();
    // A regular bounded file passes validation, then fails inside the native read.
    std::fs::write(session.workspace_root().join("failed-read.txt"),b"fixture\0read").unwrap();session
}
// Entry::Tool.result is model-facing JSON followed by owned display notices.
// Parse the real object and verify every trailing byte; never repair a failed cell.
fn cell_json(result:&str,notice_suffix:&str)->serde_json::Value {
    let mut stream=serde_json::Deserializer::from_str(result).into_iter::<serde_json::Value>();
    let value=stream.next().expect("native cell result").expect("unclipped native cell JSON");
    assert!(value.is_object(),"the kernel must return its native result object");
    assert_eq!(&result[stream.byte_offset()..],notice_suffix,"only exact owning guard notices may follow cell JSON");
    value
}
fn cell_result(turn:&mercury_engine::Turn,id:&str)->serde_json::Value {
    let (entry,result)=turn.entries.iter().enumerate().find_map(|(index,entry)|match entry {
        Entry::Tool{id:key,name,approved:true,result,..} if key==id&&name=="execute_code"=>Some((index,result)),_=>None,
    }).expect("approved native cell result");
    let reply=turn.entries[..entry].iter().rposition(|entry|matches!(entry,Entry::Assistant{..})).expect("owning assistant reply");
    let suffix:String=turn.guards.guard_receipts.iter().filter(|receipt|receipt.entry_index==reply
        &&(receipt.tool_call_id.as_deref()==Some(id)||receipt.parent_tool_call_id.as_deref()==Some(id)))
        .map(|receipt|format!("\n[Mercury guard: {}]",receipt.message)).collect();
    cell_json(result,&suffix)
}
fn assert_cells_ran(turn:&mercury_engine::Turn) {
    let mut cells=0;
    for entry in &turn.entries {
        if let Entry::Tool{id,name,result,..}=entry {if name=="execute_code" {
            cells+=1;let value=cell_result(turn,id);
            assert_eq!(value["status"],"success","runtime/host failure is a blocker, never a skipped test: {result}");
        }}
    }
    assert!(cells>0,"a native cell result is required");
}
#[test]
fn cell_json_requires_one_native_object_and_the_exact_display_suffix() {
    // Synthetic decoder negatives only, not fabricated native execution evidence.
    let body=r#"{"status":"error","error":"fixture native failure"}"#;
    let notice="\n[Mercury guard: fixture notice]";
    assert_eq!(cell_json(&format!("{body}{notice}"),notice)["error"],"fixture native failure");
    for (result,suffix) in [(body.to_owned(),notice),(format!("{body}{notice}"),""),
        (format!("{body}{notice} unexpected"),notice),(format!("{body}\n{{}}"),""),
        ("{\"status\":".to_owned(),""),("null".to_owned(),"")] {
        assert!(std::panic::catch_unwind(||cell_json(&result,suffix)).is_err(),"malformed JSON or an unowned suffix must fail: {result}");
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
    let script=Script::new(frames);let peer=Peer::start(script.clone()).await;let root=tempfile::tempdir().unwrap();let mut session=kernel_session(root.path());
    mercury_engine::settings::ProfileSettings::update(root.path(),json!({"approval_mode":"manual"}).as_object().unwrap()).unwrap();
    let cancel=CancellationToken::new();let stop=cancel.clone();let(events,inbox)=async_channel::unbounded();
    // Borrow the receiver so the controller ending cannot close final publication.
    let control=async {while let Ok(event)=inbox.recv().await {if let Event::Approval{call,answer,..}=event {if call.name=="terminal" {stop.cancel();break;}answer.send(true).await.unwrap();}}};
    let(result,())=tokio::join!(session.turn(config(&peer,Wire::Chat),"cancel nested approval".into(),events,cancel),control);result.unwrap();
    assert_eq!(session.history().turns[0].status,Status::Interrupted);
    let stopped=session.history().turns[0].clone();assert_eq!(script.sends(),2);
    assert!(std::iter::from_fn(||inbox.try_recv().ok()).any(|event|matches!(event,Event::Snapshot(history) if history.turns[0]==stopped)),"interrupted snapshot must still reach the original receiver");
    profile(root.path());run(&mut session,config(&peer,Wire::Chat)).await;
    let turn=&session.history().turns[1];assert_eq!(turn.status,Status::Complete);assert_cells_ran(turn);
    assert!(turn.guards.guard_receipts.is_empty());
    let live=cell_result(turn,"new");assert_eq!(live["tool_calls_made"],1);assert_eq!(live["kernel"]["reused"],false);assert_eq!(live["kernel"]["execution_count"],1);
    assert!(live["output"].as_str().unwrap().contains("unchanged fixture"));assert_eq!(session.history().turns[0],stopped);assert_eq!(script.sends(),4);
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
    let value=cell_result(turn,"nested-five");assert_eq!(value["tool_calls_made"],5);assert!(value["output"].as_str().unwrap().contains("five native helpers completed"));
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
    let value=cell_result(turn,"content");assert_eq!(value["tool_calls_made"],2);assert!(value["output"].as_str().unwrap().contains("native-content-contract-preserved"));
    let warnings:Vec<_>=turn.guards.guard_receipts.iter().filter(|r|r.parent_tool_call_id.as_deref()==Some("content")&&r.code==GuardCode::UnchangedRead).collect();
    assert_eq!(warnings.len(),1);assert_eq!(warnings[0].action,GuardAction::Warn);assert_eq!(warnings[0].helper_ordinal,Some(2));assert_eq!(warnings[0].observed,2);
    assert_eq!(script.sends(),2);
}

#[tokio::test]
async fn a_nested_helper_cannot_spend_the_frozen_direct_siblings_progress_credit() {
    let args=json!({"path":"failed-read.txt","offset":1,"limit":2000});let mut frames=Vec::new();
    for i in 0..5 {frames.push(Frame::sse(tool_reply(Wire::Chat,&[(&format!("failed-{i}"),"read_file",args.clone())])));}
    frames.push(Frame::sse(tool_reply(Wire::Chat,&[("progress","write_file",json!({"path":"progress.txt","content":"landed"}))])));
    frames.push(Frame::sse(tool_reply(Wire::Chat,&[
        ("nested","execute_code",json!({"code":"from hermes_tools import read_file\nprint(read_file('failed-read.txt'))\nprint('helper-returned')","reset":false})),
        ("reserved-direct","read_file",args.clone()),
    ])));
    frames.push(Frame::sse(tool_reply(Wire::Chat,&[("after-credit","read_file",args)])));
    frames.push(Frame::sse(reply(Wire::Chat,"done",false,false)));
    let script=Script::new(frames);let peer=Peer::start(script.clone()).await;let root=tempfile::tempdir().unwrap();let mut session=kernel_session(root.path());
    run(&mut session,config(&peer,Wire::Chat)).await;let turn=&session.history().turns[0];assert_eq!(turn.status,Status::Complete);assert_cells_ran(turn);
    for i in 0..5 {let id=format!("failed-{i}");assert!(turn.entries.iter().any(|entry|matches!(entry,Entry::Tool{id:key,approved:true,result,..} if key==&id&&result.contains("error")&&result.contains("NUL byte")&&!result.contains("tool_loop_refused"))));}
    assert!(turn.guards.guard_receipts.iter().any(|r|r.parent_tool_call_id.as_deref()==Some("nested")&&r.helper_ordinal==Some(1)&&r.code==GuardCode::ExactFailure&&r.action==GuardAction::RefuseAction));
    assert!(turn.entries.iter().any(|entry|matches!(entry,Entry::Tool{id,approved:true,result,..} if id=="nested"&&result.contains("tool_loop_refused")&&result.contains("helper-returned"))));
    assert!(turn.entries.iter().any(|entry|matches!(entry,Entry::Tool{id,approved:true,result,..} if id=="reserved-direct"&&result.contains("error")&&result.contains("NUL byte")&&!result.contains("tool_loop_refused"))));
    let refusal=turn.guards.guard_receipts.iter().find(|r|r.tool_call_id.as_deref()==Some("after-credit")&&r.action==GuardAction::RefuseAction).unwrap();
    assert_eq!(refusal.code,GuardCode::ExactFailure);assert_eq!(refusal.observed,6);
    assert_eq!(std::fs::read_to_string(session.workspace_root().join("progress.txt")).unwrap(),"landed");assert_eq!(script.sends(),9);
}

#[tokio::test]
async fn caught_nested_executed_failures_still_saturate_the_native_leaf() {
    let code="from hermes_tools import read_file\nerrors=0\nrefusals=0\nfor _ in range(8):\n    result=read_file('failed-read.txt')\n    if result.get('code') == 'tool_loop_refused':\n        refusals += 1\n    else:\n        assert 'NUL byte' in result['error'], result\n        try:\n            raise RuntimeError(result['error'])\n        except RuntimeError:\n            errors += 1\nassert (errors, refusals) == (5, 3)\nprint('caught-five-errors-and-three-refusals')";
    let script=Script::new(vec![cell("caught",code,false),Frame::sse(reply(Wire::Chat,"done",false,false))]);
    let peer=Peer::start(script.clone()).await;let root=tempfile::tempdir().unwrap();let mut session=kernel_session(root.path());
    run(&mut session,config(&peer,Wire::Chat)).await;let turn=&session.history().turns[0];assert_eq!(turn.status,Status::Complete);assert_cells_ran(turn);
    let value=cell_result(turn,"caught");assert_eq!(value["tool_calls_made"],8);assert!(value["output"].as_str().unwrap().contains("caught-five-errors-and-three-refusals"));
    let ordinals:Vec<_>=turn.guards.guard_receipts.iter().filter(|r|r.parent_tool_call_id.as_deref()==Some("caught")&&r.action==GuardAction::RefuseAction).map(|r|r.helper_ordinal.unwrap()).collect();assert_eq!(ordinals,[6,7,8]);
    assert!(turn.guards.guard_receipts.iter().any(|r|r.parent_tool_call_id.as_deref()==Some("caught")&&r.helper_ordinal==Some(2)&&r.code==GuardCode::ExactFailure&&r.action==GuardAction::Warn));assert_eq!(script.sends(),2);
}

#[tokio::test]
async fn an_already_cancelled_session_dispatches_no_cell_and_the_next_turn_is_live() {
    let script=Script::new(vec![cell("live","from hermes_tools import write_file\nprint(write_file('cancel-control.txt', 'landed once'))",false),Frame::sse(reply(Wire::Chat,"done",false,false))]);
    let peer=Peer::start(script.clone()).await;let root=tempfile::tempdir().unwrap();let mut session=kernel_session(root.path());
    let cancel=CancellationToken::new();cancel.cancel();let(events,inbox)=async_channel::unbounded();
    tokio::time::timeout(std::time::Duration::from_secs(30),session.turn(config(&peer,Wire::Chat),"already cancelled".into(),events,cancel)).await.expect("cancelled entry deadline").unwrap();
    let stopped=session.history().turns[0].clone();assert_eq!(stopped.status,Status::Interrupted);assert!(stopped.entries.is_empty());assert!(stopped.guards.guard_receipts.is_empty());
    let snapshots:Vec<_>=std::iter::from_fn(||inbox.try_recv().ok()).filter_map(|event|match event {Event::Snapshot(history)=>Some(history),_=>None}).collect();
    assert_eq!(snapshots.len(),2);assert_eq!(snapshots[0].turns[0].status,Status::Running);assert_eq!(snapshots[1].turns[0],stopped);
    assert_eq!(script.sends(),0);assert_eq!(script.frames.lock().unwrap().len(),2);assert!(!session.workspace_root().join("cancel-control.txt").exists());
    run(&mut session,config(&peer,Wire::Chat)).await;let live=&session.history().turns[1];assert_eq!(live.status,Status::Complete);assert_cells_ran(live);assert!(live.guards.guard_receipts.is_empty());
    assert_eq!(session.history().turns[0],stopped);assert_eq!(std::fs::read_to_string(session.workspace_root().join("cancel-control.txt")).unwrap(),"landed once");assert_eq!(script.sends(),2);
}

#[tokio::test]
async fn a_landed_nested_write_earns_one_direct_failure_retry() {
    let args=json!({"path":"failed-read.txt","offset":1,"limit":2000});let mut frames=Vec::new();
    for i in 0..5 {frames.push(Frame::sse(tool_reply(Wire::Chat,&[(&format!("failed-{i}"),"read_file",args.clone())])));}
    frames.push(cell("nested-progress","from hermes_tools import write_file\nprint(write_file('nested-progress.txt', 'landed'))",false));
    frames.push(Frame::sse(tool_reply(Wire::Chat,&[("retry","read_file",args.clone())])));
    frames.push(Frame::sse(tool_reply(Wire::Chat,&[("no-second-credit","read_file",args)])));
    frames.push(Frame::sse(reply(Wire::Chat,"done",false,false)));
    let script=Script::new(frames);let peer=Peer::start(script.clone()).await;let root=tempfile::tempdir().unwrap();let mut session=kernel_session(root.path());
    run(&mut session,config(&peer,Wire::Chat)).await;let turn=&session.history().turns[0];assert_eq!(turn.status,Status::Complete);assert_cells_ran(turn);
    assert_eq!(std::fs::read_to_string(session.workspace_root().join("nested-progress.txt")).unwrap(),"landed");
    let cell=cell_result(turn,"nested-progress");assert_eq!(cell["tool_calls_made"],1);
    for i in 0..5 {let id=format!("failed-{i}");assert!(turn.entries.iter().any(|entry|matches!(entry,Entry::Tool{id:key,approved:true,result,..} if key==&id&&result.contains("error")&&result.contains("NUL byte")&&!result.contains("tool_loop_refused"))));}
    assert!(turn.entries.iter().any(|entry|matches!(entry,Entry::Tool{id,approved:true,result,..} if id=="retry"&&result.contains("error")&&result.contains("NUL byte")&&!result.contains("tool_loop_refused"))));
    assert!(turn.entries.iter().any(|entry|matches!(entry,Entry::Tool{id,approved:false,result,..} if id=="no-second-credit"&&result.contains("tool_loop_refused"))));
    let refusal=turn.guards.guard_receipts.iter().find(|r|r.tool_call_id.as_deref()==Some("no-second-credit")&&r.action==GuardAction::RefuseAction).unwrap();assert_eq!(refusal.code,GuardCode::ExactFailure);assert_eq!(refusal.observed,6);assert_eq!(script.sends(),9);
}

fn pending_terminal_source(peer_url:&str,process_port:u16,slot:&str)->String {
    let endpoint=serde_json::to_string(&format!("{peer_url}/helper-wait/{slot}")).unwrap();let slot_literal=serde_json::to_string(slot).unwrap();
    let child=format!(r#"import json,os,socket,urllib.request
facts={{'slot':{slot_literal},'kernel_pid':__KERNEL_PID__,'process_pid':os.getpid()}}
with socket.create_connection(('127.0.0.1',{process_port}),timeout=20) as lifetime:
    lifetime.sendall((json.dumps(facts)+'\n').encode())
    headers={{'X-Fixture-Kernel':str(facts['kernel_pid']),'X-Fixture-Process':str(facts['process_pid'])}}
    request=urllib.request.Request({endpoint},headers=headers)
    opener=urllib.request.build_opener(urllib.request.ProxyHandler({{}}))
    with opener.open(request,timeout=20) as response:
        print(response.read().decode(),end='')
"#);
    let child_literal=serde_json::to_string(&child).unwrap();
    let before=if slot=="old" {"old_session_sentinel='old generation'"}else{"assert 'old_session_sentinel' not in globals()\nreplacement_sentinel='replacement generation'"};
    let after=if slot=="old" {
        "write_file('stale-after-helper.txt','FORBIDDEN OLD MUTATION')\nprint('FORBIDDEN OLD RESULT')"
    }else{
        "assert result['exit_code'] == 0, result\nassert 'completed-new' in result['output'], result\nassert 'completed-old' not in result['output'], result\nwrite_file('replacement-only.txt','replacement owns this result')\nprint(replacement_sentinel)"
    };
    format!("import os,sys,shlex\nfrom hermes_tools import terminal,write_file\n{before}\nchild={child_literal}.replace('__KERNEL_PID__',str(os.getpid()))\ncommand=shlex.quote(sys.executable.replace(chr(92),'/'))+' -c '+shlex.quote(child)\nresult=terminal(command,timeout=25)\n{after}")
}

#[tokio::test]
async fn a_dispatched_nested_terminal_cannot_deliver_late_work_into_a_replacement_kernel() {
    use tokio::io::{AsyncBufReadExt,AsyncReadExt,BufReader};
    let script=Script::new(vec![]);let old_gate=script.gate_body("http:old");let new_gate=script.gate_body("http:new");let peer=Peer::start(script.clone()).await;
    let process_listener=tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();let process_port=process_listener.local_addr().unwrap().port();
    script.push(cell("old",&pending_terminal_source(&peer.url,process_port,"old"),false));
    let root=tempfile::tempdir().unwrap();let mut session=kernel_session(root.path());let workspace=session.workspace_root().to_owned();
    let cancel=CancellationToken::new();let stop=cancel.clone();let(events,_old_inbox)=async_channel::unbounded();
    let cancel_after_dispatch=async {
        let(stream,_)=process_listener.accept().await.unwrap();let mut process=BufReader::new(stream);let mut line=String::new();process.read_line(&mut line).await.unwrap();let facts:serde_json::Value=serde_json::from_str(&line).unwrap();
        old_gate.entered().await;assert_eq!(script.helper_requests.lock().unwrap().as_slice(),&[facts.clone()]);assert_eq!(facts["slot"],"old");assert_ne!(facts["kernel_pid"],facts["process_pid"]);
        assert!(script.helper_completions.lock().unwrap().is_empty());stop.cancel();(process,facts)
    };
    let(result,(mut old_process,old_facts))=tokio::time::timeout(std::time::Duration::from_secs(30),async {
        tokio::join!(session.turn(config(&peer,Wire::Chat),"cancel after nested terminal dispatch".into(),events,cancel),cancel_after_dispatch)
    }).await.expect("old dispatched helper deadline");result.unwrap();
    let old_turn=session.history().turns[0].clone();assert_eq!(old_turn.status,Status::Interrupted);assert!(!old_turn.entries.iter().any(|entry|matches!(entry,Entry::Tool{..})));
    assert_eq!(script.sends(),1);assert!(script.helper_completions.lock().unwrap().is_empty());assert!(!workspace.join("stale-after-helper.txt").exists());
    // The child holds this independent socket over the entire blocked HTTP call.
    // EOF before HTTP release proves native cancellation retired that actual process,
    // not just an approval or model waiter. No guessed PID kill is used by this test.
    let mut byte=[0];let closed=tokio::time::timeout(std::time::Duration::from_secs(10),old_process.read(&mut byte)).await.expect("cancelled native process must release its lifetime socket");
    match closed {Ok(bytes)=>assert_eq!(bytes,0),Err(error)=>assert!(matches!(error.kind(),std::io::ErrorKind::ConnectionReset|std::io::ErrorKind::ConnectionAborted),"owned process socket must close or reset, not fail for another reason: {error}")};
    script.push(cell("replacement",&pending_terminal_source(&peer.url,process_port,"new"),false));
    script.push(cell("check","from hermes_tools import read_file\nassert replacement_sentinel == 'replacement generation'\nassert 'old_session_sentinel' not in globals()\nassert 'replacement owns this result' in read_file('replacement-only.txt')['content']\nprint('replacement-state-retained')",false));
    script.push(Frame::sse(reply(Wire::Chat,"done",false,false)));
    let(events,inbox)=async_channel::unbounded();
    let late_remote_work=async {
        let(stream,_)=process_listener.accept().await.unwrap();let mut process=BufReader::new(stream);let mut line=String::new();process.read_line(&mut line).await.unwrap();let new_facts:serde_json::Value=serde_json::from_str(&line).unwrap();
        new_gate.entered().await;let requests=script.helper_requests.lock().unwrap().clone();assert_eq!(requests,vec![old_facts.clone(),new_facts.clone()]);assert_eq!(new_facts["slot"],"new");assert_ne!(old_facts["kernel_pid"],new_facts["kernel_pid"]);assert_ne!(old_facts["process_pid"],new_facts["process_pid"]);
        old_gate.release.add_permits(1);old_gate.finished().await;
        assert_eq!(script.helper_completions.lock().unwrap().as_slice(),&["old"]);assert_eq!(new_gate.completed.available_permits(),0);assert!(!workspace.join("stale-after-helper.txt").exists());assert!(!workspace.join("replacement-only.txt").exists());
        while let Ok(event)=inbox.try_recv() {if let Event::Snapshot(history)=event {assert!(!history.turns[1].entries.iter().any(|entry|matches!(entry,Entry::Tool{..})),"old completion cannot become a replacement tool result while its own helper is still gated");}}
        new_gate.release.add_permits(1);new_gate.finished().await;
        let mut byte=[0];assert_eq!(process.read(&mut byte).await.unwrap(),0,"new process must close only after its own HTTP gate is released");
    };
    let(result,())=tokio::time::timeout(std::time::Duration::from_secs(30),async {
        tokio::join!(session.turn(config(&peer,Wire::Chat),"replacement kernel owns its pending helper".into(),events,CancellationToken::new()),late_remote_work)
    }).await.expect("replacement pending-helper deadline");result.unwrap();
    assert_eq!(session.history().turns[0],old_turn);let turn=&session.history().turns[1];assert_eq!(turn.status,Status::Complete);assert_cells_ran(turn);assert!(turn.guards.guard_receipts.is_empty());
    let results:Vec<_>=turn.entries.iter().filter_map(|entry|match entry {Entry::Tool{id,result,..}=>Some((id.as_str(),serde_json::from_str::<serde_json::Value>(result).unwrap())),_=>None}).collect();assert_eq!(results.len(),2);
    assert_eq!(results[0].0,"replacement");assert_eq!(results[0].1["tool_calls_made"],2);assert_eq!(results[0].1["kernel"]["reused"],false);assert_eq!(results[0].1["kernel"]["execution_count"],1);
    assert_eq!(results[1].0,"check");assert_eq!(results[1].1["tool_calls_made"],1);assert_eq!(results[1].1["kernel"]["reused"],true);assert_eq!(results[1].1["kernel"]["execution_count"],2);
    for (_,result) in &results {assert!(!result.to_string().contains("FORBIDDEN OLD"));assert!(!result.to_string().contains("completed-old"));}
    assert!(!workspace.join("stale-after-helper.txt").exists());assert_eq!(std::fs::read_to_string(workspace.join("replacement-only.txt")).unwrap(),"replacement owns this result");
    assert_eq!(script.helper_requests.lock().unwrap().len(),2);assert_eq!(script.helper_completions.lock().unwrap().as_slice(),&["old","new"]);assert_eq!(script.sends(),4);
    let history=session.history().clone();drop(session);let reopened=Session::open(root.path()).unwrap();assert_eq!(reopened.history(),&history);
}
