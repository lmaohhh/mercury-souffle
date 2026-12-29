//! Real native gateway acceptance/refusal, with a gated loopback inference provider.
#![cfg(test)]
use super::*;

const NATIVE_STEER_TOKEN: &str = "native-steer-fixture-token-0123456789abcdef";

async fn provider_fixture() -> (
    Config,
    tokio::sync::mpsc::UnboundedReceiver<Value>,
    Arc<tokio::sync::Semaphore>,
    tokio::task::JoinHandle<()>,
) {
    use axum::{Json, Router, http::header, routing::post};
    let (seen, received) = tokio::sync::mpsc::unbounded_channel();
    let release = Arc::new(tokio::sync::Semaphore::new(0));
    let gate = release.clone();
    let router = Router::new().route("/v1/chat/completions", post(move |Json(body): Json<Value>| {
        let seen = seen.clone();
        let gate = gate.clone();
        async move {
            seen.send(body).unwrap();
            gate.acquire().await.unwrap().forget();
            let frame = json!({"choices":[{"index":0,"delta":{"content":"Fixture reply."},"finish_reason":"stop"}]});
            ([(header::CONTENT_TYPE, "text/event-stream")], format!("data: {frame}\n\ndata: [DONE]\n\n"))
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let config = Config {
        base_url: format!("http://{}/v1", listener.local_addr().unwrap()),
        model: "steering-fixture".into(),
        api_key: String::new(),
        ..Default::default()
    };
    let server = tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    (config, received, release, server)
}

async fn attach_native(
    app: &mut Mercury,
    remote_route: bool,
    base: &str,
) -> Arc<remote::Connection> {
    let root = app.library.as_ref().unwrap().root().to_owned();
    app.connections.config.mode = if remote_route {
        connections::Mode::Remote
    } else {
        connections::Mode::Local
    };
    if remote_route {
        app.connections.config.url = base.into();
        connections::save_test_token(&root, base, NATIVE_STEER_TOKEN).unwrap();
    }
    let route = remote::Route::selected(&root, &app.connections).unwrap();
    let connection = remote::Connection::new(root.clone(), route.clone(), app.config.clone());
    let created = connection
        .request("session.create", json!({}))
        .await
        .unwrap();
    let sid = created["session_id"].as_str().unwrap().to_owned();
    let summary = match route.view_key() {
        Some(key) => remote::remote_summary(&root, &key, &json!({"id":sid})).unwrap(),
        None => app.library.as_ref().unwrap().session(&sid).unwrap(),
    };
    std::fs::create_dir_all(&summary.directory).unwrap();
    app.chat = View::default();
    app.chat.connection = Some(connection.clone());
    app.chat.sid = Some(sid);
    app.chat.ready = true;
    app.chat.draft_loaded = true;
    app.current = Some(summary);
    connection
}

async fn native_contract(remote_route: bool) {
    let (config, mut inference, release, provider) = provider_fixture().await;
    let (mut app, _) = Mercury::new();
    app.config = config.clone();
    let root = app.library.as_ref().unwrap().root().to_owned();
    mercury_engine::settings::ProfileSettings::update(
        &root,
        json!({"memory_provider":"off"}).as_object().unwrap(),
    )
    .unwrap();
    let host = mercury_gateway::GatewayHost::bind(([127, 0, 0, 1], 0).into())
        .await
        .unwrap();
    let mut gateway = mercury_gateway::GatewayConfig::new(&root, config);
    gateway.token = NATIVE_STEER_TOKEN.into();
    let owner = host.start_profile(gateway).await.unwrap();
    let connection = attach_native(&mut app, remote_route, &owner.api_base_url()).await;
    let sid = app.chat.sid.clone().unwrap();
    let admitted = connection
        .request(
            "prompt.submit",
            json!({
                "session_id":sid,"submission_id":"initial-fixture-turn","text":"original question",
            }),
        )
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(20), inference.recv())
        .await
        .unwrap()
        .unwrap();
    let snapshot = connection
        .request("session.resume", json!({"session_id":sid}))
        .await
        .unwrap();
    let generation = snapshot["execution_generation"].as_u64().unwrap();
    assert_eq!(
        snapshot["running"], true,
        "the provider gate holds a real running turn"
    );
    app.running = true;
    app.chat.generation = generation;
    app.chat.active_admission = admitted["admission_id"].as_str().map(str::to_owned);

    // The actual gateway, not a helper, rejects a stale desktop generation without admission.
    app.chat.generation = generation.wrapping_sub(1);
    app.composer = text_editor::Content::with_text("/steer stale correction");
    let task = app.update(Message::Send);
    let response = task_message(task).await;
    drop(app.update(response));
    assert!(app.banner.as_ref().unwrap().error);
    assert_eq!(app.composer.text().trim(), "/steer stale correction");
    app.chat.generation = generation;
    assert!(
        connection
            .steer_request(
                &sid,
                generation,
                "   ",
                "blank-correction",
                &CancellationToken::new()
            )
            .await
            .is_err()
    );

    app.composer = text_editor::Content::with_text("/s use the existing parser");
    let task = app.update(Message::Send);
    let response = task_message(task).await;
    drop(app.update(response));
    assert!(
        app.composer.text().trim().is_empty(),
        "{:?}",
        app.banner.as_ref().map(|b| &b.text)
    );
    assert!(
        app.banner
            .as_ref()
            .unwrap()
            .text
            .starts_with("Steering accepted")
    );
    assert!(app.chat.pending.is_none() && !app.chat.submitting && app.running && !app.stopping);
    let corrected = connection
        .request("session.resume", json!({"session_id":sid}))
        .await
        .unwrap();
    assert_eq!(corrected["execution_generation"], generation);
    assert_eq!(corrected["running"], true);
    let pending = corrected["pending"].as_array().unwrap();
    assert_eq!(pending.len(), 1, "steering adds no later-turn admission");
    assert_eq!(pending[0]["admission_id"], admitted["admission_id"]);

    release.add_permits(10);
    let finished = tokio::time::timeout(std::time::Duration::from_secs(30), async {
        loop {
            let value = connection
                .request("session.resume", json!({"session_id":sid}))
                .await
                .unwrap();
            if value["running"] == false {
                break value;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let history: History = serde_json::from_value(finished["native_history"].clone()).unwrap();
    assert_eq!(history.turns.len(), 1);
    assert_eq!(history.turns[0].prompt, "original question");
    assert_eq!(
        history.turns[0]
            .entries
            .iter()
            .filter(|entry| matches!(entry,
        Entry::User { text } if text == "use the existing parser"))
            .count(),
        1
    );
    assert!(finished["pending"].as_array().unwrap().is_empty());

    // The UI can still think the old turn runs when a completion has not reached it yet.
    app.composer = text_editor::Content::with_text("/steer too late");
    let task = app.update(Message::Send);
    let response = task_message(task).await;
    drop(app.update(response));
    assert!(app.banner.as_ref().unwrap().error);
    assert_eq!(app.composer.text().trim(), "/steer too late");
    let after = connection
        .request("session.resume", json!({"session_id":sid}))
        .await
        .unwrap();
    assert_eq!(after["native_history"], finished["native_history"]);
    assert!(after["pending"].as_array().unwrap().is_empty());
    connection.close();
    host.shutdown().await.unwrap();
    provider.abort();
}

#[test]
fn the_local_desktop_uses_native_turn_corrections_and_refuses_a_finished_turn() {
    isolated_async(|| native_contract(false));
}

#[test]
fn the_remote_desktop_uses_the_same_native_turn_correction_contract() {
    isolated_async(|| native_contract(true));
}
