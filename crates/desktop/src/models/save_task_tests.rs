//! Real native busy refusal and HTTP catalog replies, with a selected local session.
use super::*;
use axum::{Json, Router, extract::State, http::header, routing::{get, post}};
use serde_json::{Value, json};
use std::sync::{Arc, atomic::{AtomicUsize, Ordering}};

#[derive(Clone, Default)]
struct PeerState {
    entered: Arc<tokio::sync::Notify>,
    release: Arc<tokio::sync::Notify>,
    sends: Arc<AtomicUsize>,
    catalogs: Arc<AtomicUsize>,
}

struct Peer {
    base_url: String,
    state: PeerState,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Peer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Peer {
    async fn start() -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
        let state = PeerState::default();
        let app = Router::new()
            .route("/v1/chat/completions", post(hold_turn))
            .route("/v1/responses", post(hold_turn))
            .route("/v1/models", get(catalog))
            .route("/other/v1/models", get(catalog))
            .with_state(state.clone());
        let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self { base_url, state, task }
    }
}

async fn hold_turn(State(state): State<PeerState>, Json(_body): Json<Value>) -> impl axum::response::IntoResponse {
    state.sends.fetch_add(1, Ordering::SeqCst);
    state.entered.notify_one();
    state.release.notified().await;
    ([(header::CONTENT_TYPE, "text/event-stream")], concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"finished\"},\"finish_reason\":\"stop\"}]}\n\n",
        "data: [DONE]\n\n",
    ))
}

async fn catalog(State(state): State<PeerState>) -> Json<Value> {
    state.catalogs.fetch_add(1, Ordering::SeqCst);
    Json(json!({"data":[{"id":"fixture", "object":"model"}]}))
}

async fn catalog_reply(task: Task<Message>) -> Message {
    let mut stream = iced_runtime::task::into_stream(task).expect("Refresh must start real HTTP discovery");
    tokio::time::timeout(Duration::from_secs(30), async {
        while let Some(action) = stream.next().await {
            if let iced_runtime::Action::Output(message) = action
                && matches!(&message, Message::Models(Action::Loaded(_, Ok(_))))
            { return message; }
        }
        panic!("catalog task never returned a successful model listing");
    }).await.unwrap()
}

async fn configured_reply(task: Task<Message>) -> Message {
    let mut stream = iced_runtime::task::into_stream(task).expect("the owned successful Save must synchronize its selected session");
    tokio::time::timeout(Duration::from_secs(30), async {
        while let Some(action) = stream.next().await {
            if let iced_runtime::Action::Output(message) = action
                && matches!(&message, Message::Gateway(_, remote::Update::Configured(..)))
            { return message; }
        }
        panic!("the successful Save never returned a selected-session result");
    }).await.unwrap()
}

fn busy_error(message: &Message) -> String {
    let Message::Models(Action::ProviderPushed(_, Err(error))) = message else {
        panic!("the real native provider.set must reject the active turn");
    };
    assert!(error.contains("provider_busy"), "must reach the busy admission boundary, not validation or transport failure");
    error.clone()
}

async fn wait_terminal(connection: &remote::Connection, sid: &str, receipt: &Value) {
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let result = connection.request("prompt.receipt", json!({"session_id":sid,
                "ref":receipt["ref"], "admission_id":receipt["admission_id"], "include_result":true})).await.unwrap();
            if result["status"] == "terminal" {
                // Ordinary prompt execution commits a complete receipt; `published`
                // is reserved for an already-completed producer-result publication.
                assert_eq!(result["outcome"], "complete");
                assert_eq!(result["admission_id"], receipt["admission_id"]);
                assert_eq!(result["ref"], receipt["ref"]);
                assert!(result["execution_generation"].as_u64().is_some_and(|generation| generation > 0));
                assert_eq!(result["result"]["status"], "complete");
                assert_eq!(result["result"]["text"], "finished");
                assert_eq!(result["result"]["partial"], false);
                assert!(result["result"]["error"].is_null());
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }).await.unwrap();
}

async fn busy_save_and_route_owned_replies() {
    let (mut app, _directory, store) = app_with_store();
    let peer = Peer::start().await;
    app.config.base_url.clone_from(&peer.base_url);
    let active = app.config.clone();
    Preferences::save(&active, None).unwrap();
    let preferences = std::fs::read(Preferences::path().unwrap()).unwrap();
    let host = local_owner(&mut app).await;
    let connection = app.chat.connection.as_ref().unwrap().clone();
    let sid = connection.request("session.create", json!({"source":"gui"})).await.unwrap()["session_id"]
        .as_str().unwrap().to_owned();
    let receipt = connection.request("prompt.submit", json!({"session_id":sid,
        "submission_id":"other-viewer-turn", "text":"hold this turn"})).await.unwrap();
    tokio::time::timeout(Duration::from_secs(15), peer.state.entered.notified()).await.unwrap();
    // Another viewer owns the running turn; this window has an actual selected local session.
    app.chat.set_session_id_for_test(Some(sid.clone()));
    app.current = Some(app.library.as_ref().unwrap().session(&sid).unwrap());
    assert!(!app.running);
    let instance = connection.request("runtime.describe", json!({})).await.unwrap()["instance_id"].clone();
    let revision = app.chat.settings_revision_for_test();
    let committed = app.models.committed_provider_revision;
    let _ = app.update(Message::SettingsView(settings::View::CustomEndpoints));
    let _ = app.update(Message::Models(Action::EndpointProtocol(Some(EndpointProtocol::Responses))));
    let task = app.update(Message::Models(Action::SaveEndpoint));
    assert_eq!(app.chat.settings_revision_for_test(), revision, "Save gesture cannot schedule configure_session before its ACK");
    assert!(store.list().unwrap().is_empty());
    let failed = provider_reply(task).await;
    let error = busy_error(&failed);
    assert_eq!(std::fs::read(Preferences::path().unwrap()).unwrap(), preferences);
    let rejected_work = app.update(failed);
    assert_eq!(rejected_work.units(), 0);
    assert_eq!(app.models.error.as_deref(), Some(error.as_str()));
    assert_eq!(app.models.committed_provider_revision, committed);
    assert_eq!(app.chat.settings_revision_for_test(), revision);
    assert!(app.models.selected_endpoint.is_none());
    assert!(store.list().unwrap().is_empty());
    assert!(app.models.held.as_ref().unwrap().config == active);
    assert_eq!(connection.request("provider.get", json!({})).await.unwrap()["endpoint_protocol"], Value::Null);
    assert_eq!(connection.request("runtime.describe", json!({})).await.unwrap()["instance_id"], instance);

    let catalog = catalog_reply(app.update(Message::Models(Action::Refresh))).await;
    let _ = app.update(catalog);
    assert_eq!(app.models.error.as_deref(), Some(error.as_str()), "a real successful catalog cannot erase A's apply failure");
    // Both delayed messages below came from real native/HTTP tasks, not constructed completions.
    let stale_save = provider_reply(app.update(Message::Models(Action::SaveEndpoint))).await;
    busy_error(&stale_save);
    let stale_catalog = catalog_reply(app.update(Message::Models(Action::Refresh))).await;
    let _ = app.update(Message::Models(Action::CancelEndpoint));
    assert!(app.config == active, "failed Save leaves the held baseline intact");
    let _ = app.update(Message::SettingsView(settings::View::CustomEndpoints));
    let other_base = format!("{}/other/v1", peer.base_url.strip_suffix("/v1").unwrap());
    let _ = app.update(Message::BaseUrl(other_base.clone()));
    let owner_b = app.catalog_request();
    assert_eq!(app.update(stale_save).units(), 0);
    assert_eq!(app.update(stale_catalog).units(), 0);
    assert!(app.models.error.is_none(), "A's native rejection cannot attach to B's draft");
    assert!(app.catalog_request() == owner_b);
    let next = catalog_reply(app.update(Message::Models(Action::Refresh))).await;
    let _ = app.update(next);
    assert!(app.models.error.is_none(), "B's real successful catalog cannot resurrect A's failed Save");
    assert_eq!(app.models.catalog_scope.as_deref(), Some(other_base.as_str()));
    assert_eq!(peer.state.catalogs.load(Ordering::SeqCst), 3);
    assert_eq!(app.chat.settings_revision_for_test(), revision);
    assert_eq!(std::fs::read(Preferences::path().unwrap()).unwrap(), preferences);
    assert!(store.list().unwrap().is_empty());

    peer.state.release.notify_one();
    wait_terminal(&connection, &sid, &receipt).await;
    let history = mercury_engine::read_history(&app.current.as_ref().unwrap().directory).unwrap();
    assert_eq!(history.turns.len(), 1);
    let last = history.turns.last().unwrap();
    assert_eq!(last.status, mercury_engine::Status::Complete);
    assert!(last.entries.iter().any(|entry| matches!(entry,
        mercury_engine::Entry::Assistant { text, .. } if text == "finished")));
    assert_eq!(peer.state.sends.load(Ordering::SeqCst), 1, "catalogs, refusals and stale replies never start a candidate turn");
    let _ = app.update(Message::Models(Action::CancelEndpoint));
    assert!(app.config == active);
    let _ = app.update(Message::SettingsView(settings::View::CustomEndpoints));
    let _ = app.update(Message::Models(Action::EndpointProtocol(Some(EndpointProtocol::Responses))));
    let reply = provider_reply(app.update(Message::Models(Action::SaveEndpoint))).await;
    assert!(matches!(&reply, Message::Models(Action::ProviderPushed(_, Ok(_)))));
    assert_eq!(app.chat.settings_revision_for_test(), revision);
    assert_eq!(std::fs::read(Preferences::path().unwrap()).unwrap(), preferences);
    let synchronization = app.update(reply);
    assert_eq!(app.chat.settings_revision_for_test(), revision.wrapping_add(1));
    let synchronized = configured_reply(synchronization).await;
    assert!(matches!(&synchronized, Message::Gateway(_, remote::Update::Configured(_, Ok(_)))));
    let _ = app.update(synchronized);
    assert_eq!(app.models.committed_provider_revision, committed.wrapping_add(1));
    let id = app.models.selected_endpoint.as_ref().unwrap();
    assert_eq!(store.config(id).unwrap().endpoint_protocol, Some(EndpointProtocol::Responses));
    assert_ne!(std::fs::read(Preferences::path().unwrap()).unwrap(), preferences);
    assert_eq!(connection.request("provider.get", json!({})).await.unwrap()["endpoint_protocol"], "responses");
    let _ = app.update(Message::Models(Action::EndpointProtocol(Some(EndpointProtocol::Messages))));
    let _ = app.update(Message::Models(Action::CancelEndpoint));
    assert_eq!(app.config.endpoint_protocol, Some(EndpointProtocol::Responses));
    connection.close();
    host.shutdown().await.unwrap();
}

#[test]
fn endpoint_protocol_real_busy_save_catalog_and_stale_route_controls_then_owned_success() {
    crate::interaction_tests::isolated_ui_test(|| {
        tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap()
            .block_on(busy_save_and_route_owned_replies());
    });
}
