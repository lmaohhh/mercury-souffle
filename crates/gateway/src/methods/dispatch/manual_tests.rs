use super::*;
use axum::{Json, Router, http::header, routing::post};
use std::time::Duration;
use tokio::sync::mpsc;

fn owner() -> Peer {
    Peer {
        id: new_id(),
        events: Arc::default(),
        stop: CancellationToken::new(),
        canonical: true,
        local_native: true,
        provider_admin: true,
        verified_identity: None,
        member: None,
        principal: None,
        allow_unattached: false,
    }
}

fn seed(root: &std::path::Path) -> String {
    let library = Library::open(root).unwrap();
    let chat = library
        .create_session(None, Some("Manual compression"))
        .unwrap();
    let turns: Vec<_> = (0..4)
        .map(|i| {
            json!({
                "prompt": format!("marker-{i} {}", "earlier work ".repeat(100)),
                "model": "fixture", "status": {"state": "complete"},
                "entries": [{"role": "assistant", "text": "done", "calls": []}],
            })
        })
        .collect();
    mercury_engine::restore_conversation(&chat.directory, json!({"version":1,"turns":turns}))
        .unwrap();
    chat.id
}

async fn fixture(
    root: &std::path::Path,
) -> (
    RunningGateway,
    mpsc::UnboundedReceiver<Value>,
    tokio::task::JoinHandle<()>,
) {
    let (tx, rx) = mpsc::unbounded_channel();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let config = Config {
        base_url: format!("http://{}/v1", listener.local_addr().unwrap()),
        model: "fixture".into(),
        api_key: "fixture-key".into(),
        ..Default::default()
    };
    let app = Router::new().route("/v1/chat/completions", post(move |Json(body): Json<Value>| {
        tx.send(body).unwrap();
        async {
            let reply = json!({
                "choices":[{"index":0,"delta":{"content":"## Goal\nCarry the work forward."},"finish_reason":"stop"}],
                "usage":{"prompt_tokens":500,"completion_tokens":8},
            });
            ([(header::CONTENT_TYPE, "text/event-stream")], format!("data: {reply}\n\ndata: [DONE]\n\n"))
        }
    }));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let gateway = Gateway::start(GatewayConfig::new(root, config))
        .await
        .unwrap();
    (gateway, rx, server)
}

#[tokio::test]
async fn preview_is_attached_idle_only_and_writes_nothing_before_an_exact_apply() {
    let dir = tempfile::tempdir().unwrap();
    let sid = seed(dir.path());
    let (gateway, mut requests, server) = fixture(dir.path()).await;
    let shared = &gateway.shared;
    let local = owner();
    let call = async |params: Value| shared.dispatch("session.compress", &params, &local).await;
    let session = json!({"session_id":sid});
    shared
        .dispatch("session.resume", &session, &local)
        .await
        .unwrap();
    let live = shared.session(&sid).await.unwrap();
    let state = || {
        let view = lock(&live.view);
        (view.history.clone(), view.revision, view.generation)
    };
    let before = state();
    let saved = mercury_engine::read_conversation(&live.dir).unwrap();
    let preview = json!({"session_id":sid,"focus_topic":"here --dry-run"});
    let denied = shared
        .dispatch("session.compress", &preview, &owner())
        .await
        .unwrap_err();
    assert_eq!(denied.data["reason"], "not_attached");
    {
        let _busy = live.engine.lock().await;
        assert_eq!(
            call(preview.clone()).await.unwrap_err().data["reason"],
            "session_busy"
        );
    }
    for mixed in [
        json!({"session_id":sid,"action":"keep_alive","preview":true}),
        json!({"session_id":sid,"action":"keep_alive","focus_topic":"--dryrun"}),
    ] {
        assert_eq!(
            call(mixed).await.unwrap_err().data["reason"],
            "invalid_params"
        );
    }
    for params in [
        preview,
        json!({"session_id":sid,"focus":"--preview here 2"}),
        json!({"session_id":sid,"partial":true,"keep_last":2,"preview":true}),
    ] {
        let report = call(params).await.unwrap();
        assert_eq!(report["status"], "preview");
        assert_eq!(report["compressed"], false);
        assert_eq!(report["head_count"], 4);
        assert_eq!(report["tail_count"], 4);
        assert!(report["output"].as_str().unwrap().contains("4 of 8"));
    }
    assert_eq!(state(), before);
    assert_eq!(mercury_engine::read_conversation(&live.dir).unwrap(), saved);
    assert!(requests.try_recv().is_err(), "preview reached the model");

    let result = call(json!({"session_id":sid,"focus_topic":"here"}))
        .await
        .unwrap();
    assert_eq!(result["status"], "compressed");
    assert_eq!(result["checkpoint"], false);
    assert_eq!(result["before_messages"], 8);
    assert_eq!(result["after_messages"], 4);
    assert_eq!(
        result["summary"]["headline"],
        "Summarized 4 earlier messages"
    );
    let split = requests.try_recv().unwrap()["messages"].to_string();
    assert!(split.contains("marker-0") && split.contains("marker-1"));
    assert!(!split.contains("marker-2") && !split.contains("marker-3"));
    let (applied, _) = mercury_engine::read_conversation(&live.dir).unwrap();
    assert_eq!(applied.active_summary().unwrap().through, 2);
    assert_eq!(applied.turns, before.0.turns);

    let result = call(json!({"session_id":sid,"focus":"Billing Schema"}))
        .await
        .unwrap();
    assert_eq!(result["status"], "compressed");
    let focused = requests.try_recv().unwrap()["messages"].to_string();
    assert!(focused.contains("Billing Schema") && focused.contains("marker-3"));
    assert!(!focused.contains("marker-0"));
    assert!(requests.try_recv().is_err());
    assert_eq!(state().0.turns, before.0.turns);
    gateway.shutdown().await.unwrap();
    server.abort();
}

#[tokio::test]
async fn disconnect_while_waiting_to_commit_drops_the_summary_draft() {
    let dir = tempfile::tempdir().unwrap();
    let sid = seed(dir.path());
    let (gateway, mut requests, server) = fixture(dir.path()).await;
    let shared = &gateway.shared;
    let local = owner();
    let params = json!({"session_id":sid,"focus_topic":"here 1"});
    shared
        .dispatch("session.resume", &json!({"session_id":sid}), &local)
        .await
        .unwrap();
    let live = shared.session(&sid).await.unwrap();
    let saved = mercury_engine::read_conversation(&live.dir).unwrap();
    let revision = lock(&live.view).revision;
    let catalog = shared.catalog_edits.lock().await;
    let cancel = async {
        assert!(requests.recv().await.is_some());
        local.stop.cancel();
        drop(catalog);
    };
    let result = tokio::time::timeout(Duration::from_secs(15), async {
        tokio::join!(shared.dispatch("session.compress", &params, &local), cancel).0
    })
    .await
    .unwrap()
    .unwrap_err();
    assert_eq!(result.data["reason"], "cancelled");
    assert_eq!(lock(&live.view).revision, revision);
    assert_eq!(mercury_engine::read_conversation(&live.dir).unwrap(), saved);
    assert!(live.engine.try_lock().is_ok());
    gateway.shutdown().await.unwrap();
    server.abort();
}

#[test]
fn manual_compression_fences_changed_state_but_allows_only_waiting_receipt_changes() {
    assert!(!manual::outdated(true, false, false, false, false, false));
    assert!(manual::outdated(false, false, false, false, false, false));
    assert!(manual::outdated(true, true, false, false, false, false));
    assert!(manual::outdated(true, false, true, false, false, false));
    assert!(manual::outdated(true, false, false, true, false, false));
    assert!(manual::outdated(true, false, false, false, true, false));
    assert!(!manual::outdated(true, false, false, true, true, true));
}

#[test]
fn malformed_options_never_downgrade_to_plain_compression() {
    for params in [
        json!({"focus_topic":"--aggressive"}),
        json!({"aggressive":true}),
        json!({"preview":"true"}),
        json!({"partial":1}),
        json!({"keep_last":"3"}),
        json!({"focus":"--preview", "focus_topic":"topic"}),
        json!({"focus":"here 2", "keep_last":3}),
        json!({"action":"preview"}),
    ] {
        assert!(compression::request(&params).is_err(), "{params}");
    }
}
