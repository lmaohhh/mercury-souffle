//! Synthetic ownership/policy counterexamples; real native peers live in Session regressions.
use super::*;
use crate::{Entry, Status, Turn, loop_guard::{GuardAction, GuardCode}};
use serde_json::json;
use std::collections::BTreeMap;

fn call(id: &str) -> ToolCall {
    ToolCall { id:id.into(), name:"fixture_effect".into(), arguments:"{\"target\":\"fixture\"}".into() }
}
fn permit(guard: &mut ToolLoopGuard, name: &str, args: &Value, policy: ToolPolicy) -> super::Admission {
    guard.admit_batch(&[("stock",name,args,policy)]).unwrap().pop().unwrap()
}
fn observe(guard: &mut ToolLoopGuard, admission: Admission, kind: OutcomeKind, value: &Value) {
    let Admission::Permit(permit) = admission else { panic!("expected an admitted physical attempt") };
    guard.observe(permit,kind,value);
}

#[test]
fn guard_receipts_publish_once_on_the_original_execution_event_channel() {
    let runtime=ToolRuntime::new(32);
    let (events,inbox)=async_channel::unbounded::<crate::Event>();
    for index in 0..2 {
        let current=ToolCall{id:format!("read-{index}"),name:"read_file".into(),arguments:json!({"path":"same"}).to_string()};
        runtime.freeze(index,std::slice::from_ref(&current),&BTreeMap::from([("read_file".into(),"stock".into())])).unwrap();
        let notices=runtime.observe(runtime.claim(&current),OutcomeKind::Executed,&json!({"content":"same"}),&current,None,&events);
        assert_eq!(notices.len(),index);
    }
    let crate::Event::LoopGuard(receipt)=inbox.try_recv().expect("native guard event") else {panic!("wrong execution event")};
    assert_eq!(receipt.code,GuardCode::UnchangedRead);
    assert_eq!(receipt.action,GuardAction::Warn);
    assert_eq!(receipt.observed,2);
    assert_eq!(receipt.entry_index,1);
    assert_eq!(receipt.tool_call_id.as_deref(),Some("read-1"));
    assert_eq!(runtime.log().guard_receipts,vec![receipt]);
    assert!(inbox.try_recv().is_err(),"one observation must not duplicate publication");
}

#[test]
fn cancellation_warning_owns_the_first_model_slot_regardless_of_which_rpc_completed() {
    for completed in [0,1] {
        let runtime=ToolRuntime::new(32);
        let (events,_)=async_channel::unbounded::<crate::Event>();
        let owners=BTreeMap::from([("fixture_effect".into(),"stock".into())]);
        let seed=call("seed");
        runtime.freeze(0,std::slice::from_ref(&seed),&owners).unwrap();
        runtime.observe(runtime.claim(&seed),OutcomeKind::Executed,&json!({"error":"seed failure"}),&seed,None,&events);
        let calls=vec![call("first-model-slot"),call("second-model-slot")];
        runtime.freeze(0,&calls,&owners).unwrap();
        let admissions=calls.iter().map(|call|runtime.claim(call)).collect();
        {
            let mut journal=runtime.1.lock().unwrap();
            journal.begin(&calls,admissions);journal.dispatched(0);journal.dispatched(1);
            journal.complete(completed,(true,json!({"isError":true,"error":"completed native failure"})));
        }
        let mut turn=Turn {guards:Default::default(),attachments:vec![],prompt:"fixture".into(),context:String::new(),model:"fixture".into(),
            entries:vec![Entry::Assistant{text:String::new(),calls:calls.clone(),continuation:None}],status:Status::Interrupted,message_times:vec![]};
        runtime.settle_journal(&mut turn,&events);
        let notices=runtime.log().guard_receipts;
        let warning=notices.iter().find(|r|r.code==GuardCode::ExactFailure).unwrap();
        assert_eq!(warning.observed,2);
        assert_eq!(warning.tool_call_id.as_deref(),Some("first-model-slot"));
        assert_eq!(turn.entries.len(),3);
        for (slot,entry) in turn.entries.iter().skip(1).enumerate() {
            let Entry::Tool{id,approved,result,..}=entry else {panic!("missing journaled original slot")};
            assert_eq!(id,&calls[slot].id);assert_eq!(*approved,slot==completed);
            let value:Value=serde_json::from_str(result).unwrap();
            if slot==completed {assert_eq!(value["error"],"completed native failure");}
            else {assert_eq!(value["code"],"tool_effect_unconfirmed");}
        }
        runtime.settle_journal(&mut turn,&events);assert_eq!(turn.entries.len(),3);
    }
}

#[test]
fn journal_reused_id_is_deduplicated_only_in_its_own_assistant_reply() {
    let current = call("reused");
    let assistant = || Entry::Assistant { text:String::new(), calls:vec![current.clone()], continuation:None };
    let prior = Entry::Tool { id:current.id.clone(), name:current.name.clone(), approved:true, result:"previous reply result".into(), content:None };
    let mut turn = Turn { guards:Default::default(), attachments:vec![], prompt:"fixture".into(),context:String::new(),model:"fixture".into(),
        entries:vec![assistant(),prior,assistant()],status:Status::Interrupted,message_times:vec![] };
    let guard = ToolRuntime::new(32);
    guard.freeze(2,std::slice::from_ref(&current),&BTreeMap::from([(current.name.clone(),"stock".into())])).unwrap();
    let admission = guard.claim(&current);
    {
        let mut journal = guard.1.lock().unwrap();
        journal.begin(std::slice::from_ref(&current),vec![admission]);
        journal.complete(0,(true,json!({"landed":"current reply result"})));
    }
    let (events, _) = async_channel::unbounded::<crate::Event>();
    guard.settle_journal(&mut turn,&events);
    assert_eq!(turn.entries.len(),4,"earlier reply IDs cannot discard current completed results");
    assert!(matches!(&turn.entries[3],Entry::Tool { approved:true,result,.. } if result.contains("current reply result")));
    guard.settle_journal(&mut turn,&events);
    assert_eq!(turn.entries.len(),4,"settlement does not duplicate an acknowledged owning slot");
}



#[test]
fn notices_keep_native_fields_and_call_ids_do_not_import_another_reply_warning() {
    let notice = GuardReceipt::new(GuardCode::UnchangedRead,GuardAction::Warn,2,2);
    let native = json!({"content":"fixture content","lines":1});
    let annotated = annotate(native.clone(),vec![notice.clone()]);
    assert_eq!(annotated["content"],native["content"]);
    for native in [json!("scalar"),json!([1,2]),Value::Null] {
        assert_eq!(annotate(native.clone(),vec![notice.clone()]),native);
    }
    let runtime = ToolRuntime::new(32);
    let tool = call("reused");
    let owners = BTreeMap::from([(tool.name.clone(),"stock".into())]);
    runtime.freeze(0,std::slice::from_ref(&tool),&owners).unwrap();
    let (events,_) = async_channel::unbounded::<crate::Event>();
    runtime.refuse(notice,&tool,None,&events);
    assert_eq!(runtime.notices(&tool).len(),1);
    runtime.freeze(2,std::slice::from_ref(&tool),&owners).unwrap();
    assert!(runtime.notices(&tool).is_empty(),"same ID in a new reply has a new owner");
}

#[test]
fn native_process_observations_and_directory_listing_are_not_effects() {
    for action in ["poll","log","wait","list"] {
        assert_eq!(policy("process_manage",&json!({"action":action}),"processes"),ToolPolicy::Poll,"{action}");
    }
    for action in ["write","submit","close","kill"] {
        assert_eq!(policy("process_manage",&json!({"action":action}),"processes"),ToolPolicy::Effect,"{action}");
    }
    assert_eq!(policy("list_directory",&json!({"path":"."}),"stock"),ToolPolicy::Read);
}

#[test]
fn frozen_progress_credit_is_reserved_against_a_nested_leaf_and_released_if_not_run() {
    let mut guard = ToolLoopGuard::new(32);
    let args = json!({"path":"fixture"});
    for _ in 0..5 {
        let admission = permit(&mut guard,"read_file",&args,ToolPolicy::Read);
        observe(&mut guard,admission,OutcomeKind::ValidationFailure,&json!({"error":"fixture failure"}));
    }
    let progress = permit(&mut guard,"write_file",&json!({"path":"different"}),ToolPolicy::Mutation);
    observe(&mut guard,progress,OutcomeKind::Executed,&json!({"written":true}));
    let container = json!({"code":"fixture"});
    let mut frozen = guard.admit_batch(&[("stock","execute_code",&container,ToolPolicy::Container),("stock","read_file",&args,ToolPolicy::Read)]).unwrap();
    let direct = frozen.pop().unwrap();
    assert!(matches!(&direct,Admission::Permit(_)),"the frozen direct sibling owns the epoch credit");
    assert!(matches!(permit(&mut guard,"read_file",&args,ToolPolicy::Read),Admission::Refuse(_)),"a nested helper cannot spend its frozen sibling's credit");
    observe(&mut guard,direct,OutcomeKind::NotRun,&Value::Null);
    let released = permit(&mut guard,"read_file",&args,ToolPolicy::Read);
    assert!(matches!(&released,Admission::Permit(_)),"a denied/not-started slot releases rather than consumes the credit");
    observe(&mut guard,released,OutcomeKind::Executed,&json!({"error":"fixture failure"}));
    assert!(matches!(permit(&mut guard,"read_file",&args,ToolPolicy::Read),Admission::Refuse(_)));
}

#[test]
fn frozen_overshoot_reports_actual_observed_count_not_just_threshold() {
    let mut guard = ToolLoopGuard::new(32);
    let args = json!({"target":"fixture"});
    let candidates = vec![("stock","fixture_effect",&args,ToolPolicy::Effect);7];
    let frozen = guard.admit_batch(&candidates).unwrap();
    for admission in frozen { observe(&mut guard,admission,OutcomeKind::Executed,&json!({"same":"outcome"})); }
    let Admission::Refuse(receipt) = permit(&mut guard,"fixture_effect",&args,ToolPolicy::Effect) else { panic!("next reply refuses the repeated effect"); };
    assert_eq!(receipt.code,GuardCode::RepeatedEffect);
    assert_eq!(receipt.action,GuardAction::RefuseAction);
    assert_eq!(receipt.observed,7);
    assert_eq!(receipt.threshold,5);
}
