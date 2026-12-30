//! Deterministic owned-future peers, not native/process/driver acceptance.
use super::*;
use std::{future::Future, pin::Pin, sync::atomic::{AtomicBool, AtomicUsize, Ordering}, task::Poll};
use tokio::sync::oneshot;

fn context() -> CuaContext {
    CuaContext { profile_id:"profile".into(),session_id:"session".into(),actor:"actor".into(),
        execution_generation:3,route_generation:4,approval_mode:"once".into() }
}
fn target() -> CuaTarget { CuaTarget {pid:7,window_id:11} }
fn input() -> ActionRequest {
    ActionRequest::parse(&json!({"action":"click","pid":7,"window_id":11,"x":1,"y":2}),false).unwrap()
}
fn read(action: &str) -> ActionRequest {
    let args = if action == "list_windows" { json!({"action":action}) }
        else { json!({"action":action,"pid":7,"window_id":11}) };
    ActionRequest::parse(&args,false).unwrap()
}
fn call() -> ToolCall {
    ToolCall {id:"gated-call".into(),name:"computer_use".into(),arguments:"{}".into()}
}

async fn seeded(session: CuaSession) -> ProfileCua {
    let cua = ProfileCua::for_test("profile",Some(DriverConfig::for_test(PathBuf::new())));
    {
        let mut state = cua.state.lock().await;
        state.session = Some(session);
        state.connection_generation = 5;
        install_snapshot(&mut state,
            json!({"structuredContent":{"elements":[{"element_token":"s0000002a:7"}]}}),
            &context().authority(5),&target(),9).unwrap();
    }
    cua
}

struct Dropped(Arc<AtomicBool>);
impl Drop for Dropped {
    fn drop(&mut self) { self.0.store(true,Ordering::SeqCst); }
}

fn gated() -> (CuaSession, Arc<AtomicUsize>, Arc<AtomicBool>, oneshot::Sender<Value>) {
    let sends = Arc::new(AtomicUsize::new(0));
    let dropped = Arc::new(AtomicBool::new(false));
    let lifetime = Dropped(Arc::clone(&dropped));
    let observed = Arc::clone(&sends);
    let (tx,rx) = oneshot::channel();
    let mut receiver = Some(rx);
    let session = CuaSession::AsyncScripted(Box::new(move |_name,_args| {
        let _keep_owned = &lifetime;
        observed.fetch_add(1,Ordering::SeqCst);
        let rx = receiver.take().expect("accepted input must not replay");
        Box::pin(async move { Ok(rx.await?) })
    }));
    (session,sends,dropped,tx)
}

async fn pending<F: Future>(mut future: Pin<&mut F>) {
    std::future::poll_fn(|cx| {
        assert!(future.as_mut().poll(cx).is_pending(),"fixture must reach the pending boundary");
        Poll::Ready(())
    }).await;
}

async fn assert_retired(cua: &ProfileCua) {
    let state = cua.state.lock().await;
    assert!(state.session.is_none());
    assert!(state.target.is_none());
    assert!(state.capture_authority.is_none());
    assert!(state.tokens.is_empty());
}

#[tokio::test]
async fn cancellation_after_mutex_wait_wins_before_input_send() {
    let sends = Arc::new(AtomicUsize::new(0));
    let observed = Arc::clone(&sends);
    let cua = seeded(CuaSession::Scripted(Box::new(move |_,_| {
        observed.fetch_add(1,Ordering::SeqCst); Ok(json!({}))
    }))).await;
    let guard = cua.state.lock().await;
    let cancel = CancellationToken::new();
    let ctx = context(); let call = call();
    let mut waiting = Box::pin(cua.execute_input(input(),&ctx,&call,cancel.clone()));
    pending(waiting.as_mut()).await;
    cancel.cancel();
    drop(guard);
    let (ok,value) = waiting.await.unwrap();
    assert!(!ok); assert_eq!(value["status"],"cancelled");
    assert_eq!(sends.load(Ordering::SeqCst),0);
}

#[tokio::test]
async fn pre_cancelled_input_and_read_send_nothing() {
    let sends = Arc::new(AtomicUsize::new(0));
    let observed = Arc::clone(&sends);
    let cua = seeded(CuaSession::Scripted(Box::new(move |_,_| {
        observed.fetch_add(1,Ordering::SeqCst); Ok(json!({}))
    }))).await;
    let cancel = CancellationToken::new(); cancel.cancel();
    let (ok,value) = cua.execute_input(input(),&context(),&call(),cancel.clone()).await.unwrap();
    assert!(!ok); assert_eq!(value["status"],"cancelled");
    let (ok,value) = cua.execute_read(read("list_windows"),&context(),cancel).await.unwrap();
    assert!(!ok); assert_eq!(value["status"],"cancelled");
    assert_eq!(sends.load(Ordering::SeqCst),0);
}

#[tokio::test]
async fn cancellation_of_an_accepted_input_is_unknown_never_replayed() {
    let (session,sends,dropped,late) = gated();
    let cua = seeded(session).await;
    let cancel = CancellationToken::new();
    let ctx = context(); let call = call();
    let mut operation = Box::pin(cua.execute_input(input(),&ctx,&call,cancel.clone()));
    pending(operation.as_mut()).await;
    assert_eq!(sends.load(Ordering::SeqCst),1);
    cancel.cancel();
    let error = operation.await.unwrap_err();
    assert_eq!(error.code,"unknown_effect");
    assert_eq!(error.details["next_step"],"fresh_state");
    assert!(error.message.contains("not replayed"));
    assert!(late.send(json!({"structuredContent":{"verified":true}})).is_err());
    assert_retired(&cua).await;
    assert!(dropped.load(Ordering::SeqCst));
    assert_eq!(sends.load(Ordering::SeqCst),1);
}

async fn reject_old_inputs_after_reconnect(cua: &ProfileCua) {
    let sends = Arc::new(AtomicUsize::new(0));
    let observed = Arc::clone(&sends);
    {
        let mut state = cua.state.lock().await;
        state.connection_generation += 1;
        state.session = Some(CuaSession::Scripted(Box::new(move |_,_| {
            observed.fetch_add(1,Ordering::SeqCst); Ok(json!({}))
        })));
    }
    for args in [json!({"action":"click","pid":7,"window_id":11,"x":1,"y":2}),
        json!({"action":"click","pid":7,"window_id":11,"element_token":"som_old"})] {
        let error = cua.execute_input(ActionRequest::parse(&args,false).unwrap(),
            &context(),&call(),CancellationToken::new()).await.unwrap_err();
        assert_eq!(error.code,"stale_target");
    }
    assert_eq!(sends.load(Ordering::SeqCst),0);
}

#[tokio::test]
async fn dropping_accepted_input_retires_bindings_before_late_ack() {
    let (session,sends,dropped,late) = gated();
    let cua = seeded(session).await;
    let ctx = context(); let call = call();
    let mut operation = Box::pin(cua.execute_input(input(),&ctx,&call,CancellationToken::new()));
    pending(operation.as_mut()).await;
    drop(operation);
    assert_retired(&cua).await;
    assert!(dropped.load(Ordering::SeqCst));
    assert!(late.send(json!({})).is_err());
    reject_old_inputs_after_reconnect(&cua).await;
    assert_eq!(sends.load(Ordering::SeqCst),1);
}

#[tokio::test]
async fn dropping_each_pending_read_retires_bindings_including_pure_list() {
    for action in ["list_windows","capture","state"] {
        let (session,sends,dropped,late) = gated();
        let cua = seeded(session).await;
        let ctx = context();
        let mut operation = Box::pin(cua.execute_read(read(action),&ctx,CancellationToken::new()));
        pending(operation.as_mut()).await;
        drop(operation);
        assert_retired(&cua).await;
        assert!(dropped.load(Ordering::SeqCst));
        assert!(late.send(json!({"structuredContent":{"elements":[]}})).is_err());
        reject_old_inputs_after_reconnect(&cua).await;
        assert_eq!(sends.load(Ordering::SeqCst),1);
    }
}

#[tokio::test]
async fn cancelled_pending_list_never_restores_old_capture() {
    let (session,sends,dropped,late) = gated();
    let cua = seeded(session).await;
    let cancel = CancellationToken::new(); let ctx = context();
    let mut operation = Box::pin(cua.execute_read(read("list_windows"),&ctx,cancel.clone()));
    pending(operation.as_mut()).await;
    cancel.cancel();
    assert_eq!(operation.await.unwrap_err().code,"cancelled");
    assert_retired(&cua).await;
    assert!(dropped.load(Ordering::SeqCst));
    assert!(late.send(json!({})).is_err());
    assert_eq!(sends.load(Ordering::SeqCst),1);
}

#[tokio::test]
async fn successful_pure_list_retains_exact_valid_capture() {
    let cua = seeded(CuaSession::Scripted(Box::new(|name,args| {
        assert_eq!(name,"list_windows"); assert_eq!(args,&json!({}));
        Ok(json!({"structuredContent":{"windows":[]}}))
    }))).await;
    let (serial,tokens,authority) = {
        let state = cua.state.lock().await;
        (state.capture_serial,state.tokens.clone(),state.capture_authority.clone())
    };
    assert!(cua.execute_read(read("list_windows"),&context(),CancellationToken::new()).await.unwrap().0);
    let state = cua.state.lock().await;
    assert_eq!(state.capture_serial,serial);
    assert_eq!(state.tokens,tokens);
    assert_eq!(state.capture_authority,authority);
    assert_eq!(state.target,Some(target()));
    assert!(state.session.is_some());
}

#[tokio::test]
async fn failed_reconnect_clears_even_coordinate_only_capture_without_starting_a_driver() {
    let cua = seeded(CuaSession::Scripted(Box::new(|_,_| panic!("must not send")))).await;
    {
        let mut state = cua.state.lock().await;
        state.session = None;
        // The existing test config has an empty, unavailable binary path. Validation
        // must fail before spawn but after synchronous reconnect invalidation.
    }
    let error = cua.execute_input(input(),&context(),&call(),CancellationToken::new()).await.unwrap_err();
    assert_eq!(error.code,"driver_path_unavailable");
    assert_retired(&cua).await;
}

#[tokio::test]
async fn coordinate_input_requires_the_stored_capture_authority() {
    for authority in [
        CuaAuthority {actor:"other".into(),..context().authority(5)},
        CuaAuthority {session_id:"other".into(),..context().authority(5)},
        CuaAuthority {profile_id:"other".into(),..context().authority(5)},
        CuaAuthority {route_generation:99,..context().authority(5)},
        CuaAuthority {execution_generation:99,..context().authority(5)},
        CuaAuthority {connection_generation:99,..context().authority(5)},
    ] {
        let cua = seeded(CuaSession::Scripted(Box::new(|_,_| panic!("foreign capture dispatch")))).await;
        cua.state.lock().await.capture_authority = Some(authority);
        assert_eq!(cua.execute_input(input(),&context(),&call(),CancellationToken::new())
            .await.unwrap_err().code,"stale_capture_authority");
    }
}

#[test]
fn malformed_acknowledgements_are_unknown_but_empty_object_null_and_false_are_preserved() {
    let request = input();
    for malformed in [Value::Null,json!(false),json!(3),json!("ack"),json!([]),
        json!({"isError":"false"}),json!({"structuredContent":null}),json!({"structuredContent":[]}),
        json!({"content":"ack"}),json!({"verified":"true"}),
        json!({"structuredContent":{"verified":1}}),json!({"structuredContent":{"effect":false}}),
        json!({"structuredContent":{"status":[]}})] {
        let (ok,outcome) = input_outcome(&request,&target(),"bad",malformed.clone());
        assert!(!ok); assert_eq!(outcome["status"],"unknown_effect");
        assert_eq!(outcome["effect"],"unknown"); assert_eq!(outcome["verified"],Value::Null);
        assert_eq!(outcome["driver"],malformed);
        assert_eq!(outcome["error"]["code"],"driver_ack_invalid");
    }
    for (ack,effect,verified) in [
        (json!({}),"acknowledged",Value::Null),
        (json!({"isError":false,"structuredContent":{"verified":null},"verified":true}),"acknowledged",Value::Null),
        (json!({"structuredContent":{"effect":"unverifiable","verified":false}}),"unverifiable",json!(false)),
    ] {
        let (ok,outcome) = input_outcome(&request,&target(),"valid",ack);
        assert!(ok); assert_eq!(outcome["status"],"applied");
        assert_eq!(outcome["effect"],effect); assert_eq!(outcome["verified"],verified);
    }
}

#[tokio::test]
async fn malformed_capture_cannot_install_a_target_or_partial_tokens() {
    for value in [json!({}),json!({"elements":null}),json!({"elements":{}}),
        json!({"structuredContent":{"elements":false},"elements":[]}),
        json!({"isError":"false","elements":[]}),
        json!({"structuredContent":{"elements":[{"element_token":"s0000002a:7"},{"element_token":false}]}})] {
        let cua = seeded(CuaSession::Scripted(Box::new(move |_,_| Ok(value.clone())))).await;
        assert_eq!(cua.execute_read(read("capture"),&context(),CancellationToken::new())
            .await.unwrap_err().code,"driver_schema_invalid");
        let state = cua.state.lock().await;
        assert!(state.target.is_none()); assert!(state.capture_authority.is_none()); assert!(state.tokens.is_empty());
    }
    for value in [json!({"elements":[]}),json!({"structuredContent":{"elements":[]}})] {
        let cua = seeded(CuaSession::Scripted(Box::new(move |_,_| Ok(value.clone())))).await;
        let (ok,snapshot) = cua.execute_read(read("capture"),&context(),CancellationToken::new()).await.unwrap();
        assert!(ok); assert_eq!(snapshot["elements"],json!([]));
        let state = cua.state.lock().await;
        assert_eq!(state.target,Some(target())); assert!(state.tokens.is_empty());
    }
}

#[tokio::test]
async fn malformed_ack_stops_public_batch_after_one_input_without_recapture_or_replay() {
    let sends = Arc::new(AtomicUsize::new(0)); let observed = Arc::clone(&sends);
    let cua = Arc::new(seeded(CuaSession::Scripted(Box::new(move |name,_| {
        assert_eq!(name,"click"); assert_eq!(observed.fetch_add(1,Ordering::SeqCst),0);
        Ok(Value::Null)
    }))).await);
    let tools = cua.external_tools("session","actor",3,4,"once");
    let tool = &tools[1];
    let call = ToolCall {id:"batch".into(),name:"computer_use_batch".into(),
        arguments:json!({"actions":[{"action":"click","pid":7,"window_id":11,"x":1,"y":2},
            {"action":"list_windows"}]}).to_string()};
    let (events,receiver) = async_channel::unbounded();
    let approval = async move {
        let Event::Approval {answer,..} = receiver.recv().await.unwrap() else {panic!("approval")};
        answer.send(true).await.unwrap();
    };
    let (result,()) = tokio::join!((tool.handler)(call,events,CancellationToken::new()),approval);
    let (ok,result) = result.unwrap();
    assert!(!ok); assert_eq!(result["status"],"batch_stopped");
    assert_eq!(result["results"].as_array().unwrap().len(),1);
    assert_eq!(result["results"][0]["status"],"unknown_effect");
    assert_eq!(sends.load(Ordering::SeqCst),1);
    assert_retired(&cua).await;
}
