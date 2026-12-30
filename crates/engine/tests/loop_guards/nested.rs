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
