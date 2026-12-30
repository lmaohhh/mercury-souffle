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

#[tokio::test]
async fn invalid_native_pagination_counts_but_does_not_request_approval() {
    let mut frames=Vec::new();
    for i in 0..6 {frames.push(Frame::sse(tool_reply(Wire::Chat,&[(&format!("bad-{i}"),"read_file",json!({"path":"evidence.txt","offset":0,"limit":2000}))])));}
    frames.push(Frame::sse(tool_reply(Wire::Chat,&[("valid","read_file",json!({"path":"evidence.txt","offset":1,"limit":2000}))])));
    frames.push(Frame::sse(reply(Wire::Chat,"done",false,false)));
    let script=Script::new(frames);let peer=Peer::start(script.clone()).await;let root=tempfile::tempdir().unwrap();profile(root.path());
    mercury_engine::settings::ProfileSettings::update(root.path(),json!({"approval_mode":"manual"}).as_object().unwrap()).unwrap();
    let mut session=Session::open(root.path()).unwrap();std::fs::write(session.workspace_root().join("evidence.txt"),"unchanged fixture").unwrap();
    let(events,inbox)=async_channel::unbounded();
    let approve=async {
        while let Ok(event)=inbox.recv().await {
            if let Event::Approval{call,answer,..}=event {assert_eq!(call.id,"valid","validation failures and guard refusals cannot prompt");answer.send(true).await.unwrap();return;}
        }
        panic!("the valid control must reach native approval");
    };
    let(result,())=tokio::time::timeout(std::time::Duration::from_secs(30),async {
        tokio::join!(session.turn(config(&peer,Wire::Chat),"validate pagination before approval".into(),events,CancellationToken::new()),approve)
    }).await.expect("pagination fixture deadline");result.unwrap();
    let turn=&session.history().turns[0];assert_eq!(turn.status,Status::Complete);
    let results:Vec<_>=turn.entries.iter().filter_map(|entry|match entry {Entry::Tool{id,approved,result,..}=>Some((id.as_str(),*approved,result.as_str())),_=>None}).collect();
    assert_eq!(results.len(),7);
    for (i,result) in results[..5].iter().enumerate() {assert_eq!(result.0,format!("bad-{i}"));assert!(!result.1);assert!(result.2.contains("offset must be a 1-indexed line number"));assert!(!result.2.contains("tool_loop_refused"));}
    assert!(!results[0].2.contains("Mercury guard:"));assert!(results[1].2.contains("Mercury guard:"),"the second validation failure is visible in its result body");
    assert_eq!((results[5].0,results[5].1),("bad-5",false));assert!(results[5].2.contains("tool_loop_refused"));
    assert_eq!((results[6].0,results[6].1),("valid",true));assert!(results[6].2.contains("unchanged fixture"));
    let exact:Vec<_>=turn.guards.guard_receipts.iter().filter(|r|r.code==GuardCode::ExactFailure).collect();
    assert_eq!(exact.len(),2);assert_eq!((exact[0].tool_call_id.as_deref(),exact[0].action,exact[0].observed),(Some("bad-1"),GuardAction::Warn,2));
    assert_eq!((exact[1].tool_call_id.as_deref(),exact[1].action,exact[1].observed),(Some("bad-5"),GuardAction::RefuseAction,5));
    assert_eq!(script.sends(),8);assert_eq!(std::fs::read_to_string(session.workspace_root().join("evidence.txt")).unwrap(),"unchanged fixture");
}

#[tokio::test]
async fn approval_denials_are_neutral_and_refusal_skips_the_sixth_approval() {
    let args=json!({"body":"same"});let mut frames=Vec::new();
    for prefix in ["denied","allowed"] {for i in 0..6 {frames.push(Frame::sse(tool_reply(Wire::Chat,&[(&format!("{prefix}-{i}"),"mcp__failure",args.clone())])));}}
    frames.push(Frame::sse(tool_reply(Wire::Chat,&[("changed","mcp__failure",json!({"body":"changed"}))])));
    frames.push(Frame::sse(reply(Wire::Chat,"done",false,false)));
    let script=Script::new(frames);let peer=Peer::start(script.clone()).await;let root=tempfile::tempdir().unwrap();profile(root.path());mcp(root.path(),&peer,false);
    mercury_engine::settings::ProfileSettings::update(root.path(),json!({"approval_mode":"manual"}).as_object().unwrap()).unwrap();
    let mut session=Session::open(root.path()).unwrap();let(events,inbox)=async_channel::unbounded();
    let expected:Vec<_>=(0..6).map(|i|(format!("denied-{i}"),false)).chain((0..5).map(|i|(format!("allowed-{i}"),true))).chain(std::iter::once(("changed".into(),true))).collect();
    let approve=async {
        let mut answered=Vec::new();
        while answered.len()<expected.len() {
            if let Event::Approval{call,answer,..}=inbox.recv().await.expect("approval channel closed") {
                let (id,approved)=&expected[answered.len()];assert_eq!(&call.id,id,"a guard refusal must precede approval");
                answer.send(*approved).await.unwrap();answered.push(call.id);
            }
        }
        answered
    };
    let(result,answered)=tokio::time::timeout(std::time::Duration::from_secs(30),async {
        tokio::join!(session.turn(config(&peer,Wire::Chat),"denial is not failed execution".into(),events,CancellationToken::new()),approve)
    }).await.expect("approval fixture deadline");result.unwrap();assert_eq!(answered,expected.iter().map(|(id,_)|id.clone()).collect::<Vec<_>>());
    let turn=&session.history().turns[0];assert_eq!(turn.status,Status::Complete);
    for i in 0..6 {let id=format!("denied-{i}");assert!(turn.entries.iter().any(|entry|matches!(entry,Entry::Tool{id:key,approved:false,result,..} if key==&id&&!result.contains("tool_loop_refused"))));assert!(!turn.guards.guard_receipts.iter().any(|r|r.tool_call_id.as_deref()==Some(id.as_str())));}
    assert_eq!(script.calls.load(std::sync::atomic::Ordering::SeqCst),6);assert_eq!(script.effects.lock().unwrap().len(),6);
    assert_eq!(script.effects.lock().unwrap().iter().filter(|row|row["params"]["arguments"]["body"]=="same").count(),5);
    assert!(turn.guards.guard_receipts.iter().any(|r|r.code==GuardCode::ExactFailure&&r.action==GuardAction::Warn&&r.tool_call_id.as_deref()==Some("allowed-1")&&r.observed==2));
    assert!(turn.entries.iter().any(|entry|matches!(entry,Entry::Tool{id,approved:false,result,..} if id=="allowed-5"&&result.contains("tool_loop_refused"))));
    assert!(turn.entries.iter().any(|entry|matches!(entry,Entry::Tool{id,approved:true,result,..} if id=="changed"&&result.contains("fixture failure"))));assert_eq!(script.sends(),14);
}

#[tokio::test]
async fn a_reused_call_id_does_not_inherit_an_earlier_replies_warning() {
    let args=json!({"path":"evidence.txt","offset":1,"limit":2000});
    let script=Script::new(vec![
        Frame::sse(tool_reply(Wire::Chat,&[("first","read_file",args.clone())])),
        Frame::sse(tool_reply(Wire::Chat,&[("reused","read_file",args)])),
        Frame::sse(tool_reply(Wire::Chat,&[("reused","read_file",json!({"path":"other.txt","offset":1,"limit":2000}))])),
        Frame::sse(reply(Wire::Chat,"done",false,false)),
    ]);
    let peer=Peer::start(script.clone()).await;let root=tempfile::tempdir().unwrap();profile(root.path());let mut session=Session::open(root.path()).unwrap();
    std::fs::write(session.workspace_root().join("evidence.txt"),"same file").unwrap();std::fs::write(session.workspace_root().join("other.txt"),"different file").unwrap();
    run(&mut session,config(&peer,Wire::Chat)).await;let turn=&session.history().turns[0];assert_eq!(turn.status,Status::Complete);
    let results:Vec<_>=turn.entries.iter().filter_map(|entry|match entry {Entry::Tool{id,approved:true,result,..} if id=="reused"=>Some(result),_=>None}).collect();
    assert_eq!(results.len(),2);assert!(results[0].contains("Mercury guard:"));assert!(!results[1].contains("Mercury guard:"),"warning lookup must bind the owning reply/slot, not just the reused string ID");
    let clean:serde_json::Value=serde_json::from_str(results[1]).expect("unwarned native read keeps its original object");assert!(clean["content"].as_str().unwrap().contains("different file"));
    let warnings:Vec<_>=turn.guards.guard_receipts.iter().filter(|r|r.tool_call_id.as_deref()==Some("reused")&&r.code==GuardCode::UnchangedRead).collect();assert_eq!(warnings.len(),1);
    let owner=turn.entries.iter().position(|entry|matches!(entry,Entry::Assistant{calls,..} if calls.first().is_some_and(|call|call.id=="reused"))).unwrap();assert_eq!(warnings[0].entry_index,owner);
    assert_eq!(script.sends(),4);
}

#[tokio::test]
async fn real_process_poll_and_fixed_log_pages_remain_observations_past_six() {
    let script=Script::new(vec![
        Frame::sse(tool_reply(Wire::Chat,&[("launch","terminal",json!({"command":"printf 'stable-process-output\\n'","timeout":10}))])),
        Frame::sse(reply(Wire::Chat,"launched",false,false)),
    ]);
    let peer=Peer::start(script.clone()).await;let root=tempfile::tempdir().unwrap();profile(root.path());let mut session=Session::open(root.path()).unwrap();session.enable_local_processes("guard-fixture").unwrap();
    run(&mut session,config(&peer,Wire::Chat)).await;
    let launch=session.history().turns[0].entries.iter().find_map(|entry|match entry {Entry::Tool{id,approved:true,result,..} if id=="launch"=>Some(result),_=>None}).expect("native terminal actually ran");
    let launched:serde_json::Value=serde_json::from_str(launch).unwrap();assert_eq!(launched["exit_code"],0);assert!(launched["output"].as_str().unwrap().contains("stable-process-output"));let id=launched["session_id"].as_str().unwrap().to_owned();
    mercury_engine::settings::ProfileSettings::update(root.path(),json!({"approval_mode":"smart"}).as_object().unwrap()).unwrap();
    for (index,action) in ["poll","log"].into_iter().enumerate() {
        let args=if action=="log" {json!({"action":action,"session_id":id,"offset":0,"limit":10})}else{json!({"action":action,"session_id":id})};
        for i in 0..8 {script.push(Frame::sse(tool_reply(Wire::Chat,&[(&format!("{action}-{i}"),"process_manage",args.clone())])));}
        script.push(Frame::sse(reply(Wire::Chat,"observed",false,false)));
        let events=run(&mut session,config(&peer,Wire::Chat)).await;assert!(!events.iter().any(|event|matches!(event,Event::Approval{..})),"poll/log must remain approval-neutral reads");
        let turn=&session.history().turns[index+1];assert_eq!(turn.status,Status::Complete);assert!(turn.guards.guard_receipts.is_empty(),"all-poll observations must not become effect/read/sequence warnings: {:?}",turn.guards);
        let pages:Vec<_>=turn.entries.iter().filter_map(|entry|match entry {Entry::Tool{name,approved,result,..} if name=="process_manage"=>{assert!(*approved);Some(serde_json::from_str::<serde_json::Value>(result).expect("native process page"))},_=>None}).collect();assert_eq!(pages.len(),8);
        for page in &pages {assert_eq!(page["session_id"],id);assert_eq!(page["status"],"exited");assert_eq!(page["exit_code"],0);assert!(page["error"].is_null());}
        if action=="log" {for page in &pages {assert!(page["output"].as_str().unwrap().contains("stable-process-output"));}} else {for page in &pages[1..] {assert_eq!(page["output"],"");}}
    }
    assert!(!session.process_controls().unwrap().has_running_jobs());assert_eq!(script.sends(),20);
}

fn policy_row(name:&str,annotations:Option<serde_json::Value>)->serde_json::Value {
    let mut row=json!({"name":name,"description":"Owner-authored policy fixture","inputSchema":{"type":"object"}});
    if let Some(annotations)=annotations {row["annotations"]=annotations;}
    row
}

async fn owner_policy_case(name:&str,row:serde_json::Value,args:serde_json::Value,interleaved:bool,refusal:Option<GuardCode>) {
    use std::sync::atomic::Ordering::SeqCst;
    let exposed=format!("mcp__{name}");let mut frames=Vec::new();
    for i in 0..6 {
        let id=format!("probe-{i}");let separator=format!("separator-{i}");let path=format!("separator-{i}.txt");
        let mut calls=vec![(id.as_str(),exposed.as_str(),args.clone())];
        if interleaved {calls.push((separator.as_str(),"read_file",json!({"path":path,"offset":1,"limit":2000})));}
        frames.push(Frame::sse(tool_reply(Wire::Chat,&calls)));
    }
    frames.push(Frame::sse(reply(Wire::Chat,"done",false,false)));
    let script=Script::new(frames);*script.tool_rows.lock().unwrap()=Some(vec![row.clone()]);
    let peer=Peer::start(script.clone()).await;let root=tempfile::tempdir().unwrap();profile(root.path());mcp(root.path(),&peer,true);
    let mut session=Session::open(root.path()).unwrap();
    for i in 0..6 {std::fs::write(session.workspace_root().join(format!("separator-{i}.txt")),format!("independent separator {i}")).unwrap();}
    run(&mut session,config(&peer,Wire::Chat)).await;let turn=&session.history().turns[0];assert_eq!(turn.status,Status::Complete);
    let target:Vec<_>=turn.entries.iter().filter_map(|entry|match entry {Entry::Tool{name,approved,result,..} if name==&exposed=>Some((*approved,result.as_str())),_=>None}).collect();assert_eq!(target.len(),6);
    let executed=if refusal.is_some() {5}else{6};
    for result in &target[..executed] {assert!(result.0);assert!(result.1.starts_with(&json!({"ok":true,"fixture":"stable native policy result"}).to_string()));}
    if let Some(code)=refusal {
        assert!(!target[5].0);assert!(target[5].1.contains("tool_loop_refused"));
        let receipt=turn.guards.guard_receipts.iter().find(|r|r.tool_call_id.as_deref()==Some("probe-5")&&r.action==GuardAction::RefuseAction).unwrap();assert_eq!(receipt.code,code);assert_eq!(receipt.observed,5);
    } else {
        assert!(!turn.guards.guard_receipts.iter().any(|r|r.code==GuardCode::UnchangedRead||r.code==GuardCode::RepeatedEffect),"owner metadata/fake model annotations cannot turn this interleaved effect or poll into a read: {:?}",turn.guards);
    }
    if refusal==Some(GuardCode::UnchangedRead) {
        let warning=turn.guards.guard_receipts.iter().find(|r|r.code==GuardCode::UnchangedRead&&r.action==GuardAction::Warn).unwrap();assert_eq!(warning.tool_call_id.as_deref(),Some("probe-1"));assert_eq!(warning.observed,2);
    }
    if name.ends_with("_poll") {assert!(turn.guards.guard_receipts.is_empty(),"annotated native polling must not become read, effect or consecutive-result advice: {:?}",turn.guards);}
    if interleaved {assert_eq!(turn.entries.iter().filter(|entry|matches!(entry,Entry::Tool{name,approved:true,..} if name=="read_file")).count(),6);}
    assert_eq!(script.calls.load(SeqCst),executed);let effects=script.effects.lock().unwrap();assert_eq!(effects.len(),executed);
    assert_eq!(effects.iter().filter(|row|row["params"]["name"]==name).count(),executed);
    for effect in effects.iter() {assert_eq!(effect["params"]["arguments"],args);assert_eq!(effect["result"],json!({"ok":true,"fixture":"stable native policy result"}));}
    let catalogs=script.served_tool_rows.lock().unwrap();assert!(!catalogs.is_empty());for catalog in catalogs.iter() {assert_eq!(catalog,&vec![row.clone()],"the actual owning server, not model arguments, supplied annotations");}
    assert_eq!(script.sends(),7);
}

#[tokio::test]
async fn owning_mcp_rows_classify_interleaved_reads_and_poll_overrides_hints() {
    // Use the same exposed name on distinct real connector owners. Tool spelling
    // alone cannot distinguish these cases; only each live raw server row can.
    let name="policy_probe";
    owner_policy_case(name,policy_row(name,Some(json!({"readOnlyHint":true,"idempotentHint":false}))),json!({"body":"same","annotations":{"readOnlyHint":false,"idempotentHint":false}}),true,Some(GuardCode::UnchangedRead)).await;
    owner_policy_case(name,policy_row(name,Some(json!({"readOnlyHint":false,"idempotentHint":true}))),json!({"body":"same"}),true,Some(GuardCode::UnchangedRead)).await;
    owner_policy_case(name,policy_row(name,None),json!({"body":"same"}),true,None).await;
    owner_policy_case(name,policy_row(name,Some(json!({"readOnlyHint":false,"idempotentHint":false}))),json!({"body":"same","readOnlyHint":true,"idempotentHint":true,"annotations":{"readOnlyHint":true,"idempotentHint":true}}),true,None).await;
    let poll="policy_probe_poll";
    owner_policy_case(poll,policy_row(poll,Some(json!({"readOnlyHint":true,"idempotentHint":true}))),json!({"body":"same"}),true,None).await;
    owner_policy_case(poll,policy_row(poll,Some(json!({"readOnlyHint":true,"idempotentHint":true}))),json!({"body":"same"}),false,None).await;
}

#[tokio::test]
async fn unannotated_and_fake_annotated_effects_keep_their_consecutive_effect_limit() {
    let name="policy_probe";
    owner_policy_case(name,policy_row(name,None),json!({"body":"same"}),false,Some(GuardCode::RepeatedEffect)).await;
    owner_policy_case(name,policy_row(name,Some(json!({"readOnlyHint":false,"idempotentHint":false}))),json!({"body":"same","readOnlyHint":true,"idempotentHint":true,"annotations":{"readOnlyHint":true,"idempotentHint":true}}),false,Some(GuardCode::RepeatedEffect)).await;
}

#[tokio::test]
async fn native_list_directory_is_an_unchanged_read_even_between_distinct_file_reads() {
    let mut frames=Vec::new();
    for i in 0..6 {frames.push(Frame::sse(tool_reply(Wire::Chat,&[
        (&format!("directory-{i}"),"list_directory",json!({"path":".","limit":200})),
        (&format!("separator-{i}"),"read_file",json!({"path":format!("separator-{i}.txt"),"offset":1,"limit":2000})),
    ])));}
    frames.push(Frame::sse(reply(Wire::Chat,"done",false,false)));
    let script=Script::new(frames);let peer=Peer::start(script.clone()).await;let root=tempfile::tempdir().unwrap();profile(root.path());let mut session=Session::open(root.path()).unwrap();
    for i in 0..6 {std::fs::write(session.workspace_root().join(format!("separator-{i}.txt")),format!("separator evidence {i}")).unwrap();}
    run(&mut session,config(&peer,Wire::Chat)).await;let turn=&session.history().turns[0];assert_eq!(turn.status,Status::Complete);
    let directories:Vec<_>=turn.entries.iter().filter_map(|entry|match entry {Entry::Tool{name,approved,result,..} if name=="list_directory"=>Some((*approved,result.as_str())),_=>None}).collect();assert_eq!(directories.len(),6);
    for (approved,result) in &directories[..5] {assert!(*approved);assert!(result.contains("separator-0.txt"));assert!(!result.contains("tool_loop_refused"));}
    assert!(!directories[5].0);assert!(directories[5].1.contains("tool_loop_refused"));
    let warning=turn.guards.guard_receipts.iter().find(|r|r.code==GuardCode::UnchangedRead&&r.action==GuardAction::Warn).unwrap();assert_eq!(warning.tool_call_id.as_deref(),Some("directory-1"));assert_eq!(warning.observed,2);
    let refusal=turn.guards.guard_receipts.iter().find(|r|r.action==GuardAction::RefuseAction).unwrap();assert_eq!(refusal.code,GuardCode::UnchangedRead);assert_eq!(refusal.tool_call_id.as_deref(),Some("directory-5"));assert_eq!(refusal.observed,5);
    assert_eq!(turn.entries.iter().filter(|entry|matches!(entry,Entry::Tool{name,approved:true,..} if name=="read_file")).count(),6);assert_eq!(script.sends(),7);assert_eq!(script.calls.load(std::sync::atomic::Ordering::SeqCst),0);
}
