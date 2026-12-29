//! Exercise the desktop command handoff at the gateway wire, not a method-name helper.
use super::*;
use iced::futures::StreamExt;

async fn gateway_fixture() -> (String, tokio::sync::mpsc::UnboundedReceiver<Value>, tokio::task::JoinHandle<()>) {
    use axum::{Json, Router, extract::{WebSocketUpgrade, ws::Message as WsMessage}, routing::{get, post}};
    let (sent, received) = tokio::sync::mpsc::unbounded_channel();
    let router = Router::new()
        .route("/api/auth/ws-ticket", post(|| async { Json(json!({"ticket":"fixture"})) }))
        .route("/api/ws", get(move |ws: WebSocketUpgrade| {
            let sent = sent.clone();
            async move {
                ws.protocols(["hermes-gateway-v1"]).on_upgrade(move |mut socket| async move {
                    while let Some(Ok(WsMessage::Text(text))) = socket.recv().await {
                        let request: Value = serde_json::from_str(&text).unwrap();
                        sent.send(request.clone()).unwrap();
                        let result = match request["method"].as_str() {
                            Some("session.steer") => json!({"status":"accepted","execution_generation":7}),
                            _ => json!({"admission_id":"fixture-admission","status":"queued"}),
                        };
                        let reply = json!({"jsonrpc":"2.0","id":request["id"],"result":result});
                        if socket.send(WsMessage::Text(reply.to_string().into())).await.is_err() { break; }
                    }
                })
            }
        }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap(); });
    (base, received, server)
}

async fn remote_chat(app: &mut Mercury, base: &str) -> Arc<remote::Connection> {
    let root = app.library.as_ref().unwrap().root().to_owned();
    connections::save_test_token(&root, base, "fixture-token").unwrap();
    app.connections.config.mode = connections::Mode::Remote;
    app.connections.config.url = base.into();
    let route = remote::Route::selected(&root, &app.connections).unwrap();
    let summary = remote::remote_summary(&root, &route.view_key().unwrap(), &json!({"id":"steer-chat"})).unwrap();
    std::fs::create_dir_all(&summary.directory).unwrap();
    let connection = remote::Connection::new(root, route, app.config.clone());
    connection.connect().await.unwrap();
    app.chat = View::default();
    app.chat.connection = Some(connection.clone());
    app.chat.sid = Some(summary.id.clone());
    app.chat.ready = true;
    app.chat.draft_loaded = true;
    app.chat.generation = 7;
    app.chat.active_admission = Some("running-admission".into());
    app.current = Some(summary);
    app.running = true;
    connection
}

async fn task_message(task: Task<Message>) -> Message {
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        let mut stream = iced_runtime::task::into_stream(task).expect("the command must dispatch a task");
        while let Some(action) = stream.next().await {
            if let iced_runtime::Action::Output(message) = action { return message; }
        }
        panic!("the command produced no desktop response");
    }).await.expect("the fixture did not answer")
}

#[test]
fn steer_and_its_alias_use_the_running_turn_rpc_not_prompt_submission() {
    crate::interaction_tests::isolated_ui_test(|| {
        tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap().block_on(async {
            let (base, mut received, server) = gateway_fixture().await;
            let (mut app, _boot) = Mercury::new();
            let connection = remote_chat(&mut app, &base).await;
            for command in ["/steer use the existing parser", "/s use the existing parser"] {
                app.composer = text_editor::Content::with_text(command);
                let task = app.update(Message::Send);
                let response = task_message(task).await;
                let request = received.recv().await.unwrap();
                assert_eq!(request["method"], "session.steer", "steering must not queue an ordinary prompt");
                assert_eq!(request["params"]["session_id"], "steer-chat");
                assert_eq!(request["params"]["text"], "use the existing parser");
                assert_eq!(request["params"]["execution_generation"], 7);
                assert!(request["params"]["request_id"].is_string());
                for forbidden in ["queued", "submission_id", "interrupt_admission_id", "attachments"] {
                    assert!(request["params"].get(forbidden).is_none(), "steering carried {forbidden}");
                }
                assert_eq!(app.composer.text().trim(), command, "the command stays until acceptance");
                assert!(app.chat.pending_submission_for_test().is_none());
                drop(app.update(response));
                assert!(app.composer.text().trim().is_empty());
                assert!(app.running);
            }
            assert!(received.try_recv().is_err(), "steering must not send a fallback request");
            connection.close();
            server.abort();
        });
    });
}
