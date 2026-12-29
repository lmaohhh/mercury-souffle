//! Exercise the desktop command handoff at the gateway wire, not a method-name helper.
use super::*;
use iced::futures::StreamExt;

type FixtureReply = Arc<std::sync::Mutex<Option<Value>>>;

async fn gateway_fixture() -> (
    String,
    tokio::sync::mpsc::UnboundedReceiver<Value>,
    FixtureReply,
    tokio::task::JoinHandle<()>,
) {
    use axum::{
        Json, Router,
        extract::{WebSocketUpgrade, ws::Message as WsMessage},
        routing::{get, post},
    };
    let (sent, received) = tokio::sync::mpsc::unbounded_channel();
    let reply: FixtureReply = Arc::new(std::sync::Mutex::new(None));
    let response = reply.clone();
    let router = Router::new()
        .route("/api/auth/ws-ticket", post(|| async { Json(json!({"ticket":"fixture"})) }))
        .route("/api/ws", get(move |ws: WebSocketUpgrade| {
            let sent = sent.clone();
            let response = response.clone();
            async move {
                ws.protocols(["hermes-gateway-v1"]).on_upgrade(move |mut socket| async move {
                    while let Some(Ok(WsMessage::Text(text))) = socket.recv().await {
                        let request: Value = serde_json::from_str(&text).unwrap();
                        sent.send(request.clone()).unwrap();
                        let result = match request["method"].as_str() {
                            Some("session.steer") => json!({"status":"accepted","execution_generation":7}),
                            _ => json!({"admission_id":"fixture-admission","status":"queued"}),
                        };
                        let mut reply = response.lock().unwrap().clone()
                            .unwrap_or_else(|| json!({"result":result}));
                        if reply["disconnect"] == true { break; }
                        reply["jsonrpc"] = json!("2.0");
                        reply["id"] = request["id"].clone();
                        if socket.send(WsMessage::Text(reply.to_string().into())).await.is_err() { break; }
                    }
                })
            }
        }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    (base, received, reply, server)
}

async fn remote_chat(app: &mut Mercury, base: &str) -> Arc<remote::Connection> {
    let root = app.library.as_ref().unwrap().root().to_owned();
    connections::save_test_token(&root, base, "fixture-token").unwrap();
    app.connections.config.mode = connections::Mode::Remote;
    app.connections.config.url = base.into();
    let route = remote::Route::selected(&root, &app.connections).unwrap();
    let summary = remote::remote_summary(
        &root,
        &route.view_key().unwrap(),
        &json!({"id":"steer-chat"}),
    )
    .unwrap();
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

// The application batches even empty tasks. Prove no scheduled units or emitted actions,
// then retain the direct slash guard's literal no-stream contract as a separate check.
async fn assert_refused_send(app: &mut Mercury) {
    let command = app.composer.text();
    let task = app.update(Message::Send);
    assert_eq!(task.units(), 0, "a refused steering command scheduled work");
    if let Some(mut stream) = iced_runtime::task::into_stream(task) {
        assert!(
            tokio::time::timeout(std::time::Duration::from_secs(10), stream.next())
                .await
                .expect("a refused steering command did not finish")
                .is_none(),
            "a refused steering command emitted an Iced action"
        );
    }
    assert!(
        app.chat.pending.is_none() && !app.chat.submitting,
        "a refusal must not create a prompt admission"
    );
    let direct = crate::slash::run_with_origin(app, &command, true)
        .expect("the fixture supplies a steering command");
    assert!(
        iced_runtime::task::into_stream(direct).is_none(),
        "the steering guard itself must return a true no-op"
    );
}

async fn task_message(task: Task<Message>) -> Message {
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        let mut stream =
            iced_runtime::task::into_stream(task).expect("the command must dispatch a task");
        while let Some(action) = stream.next().await {
            if let iced_runtime::Action::Output(message) = action {
                return message;
            }
        }
        panic!("the command produced no desktop response");
    })
    .await
    .expect("the fixture did not answer")
}

#[test]
fn steer_and_its_alias_use_the_running_turn_rpc_not_prompt_submission() {
    crate::interaction_tests::isolated_ui_test(|| {
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let (base, mut received, _reply, server) = gateway_fixture().await;
                let (mut app, _boot) = Mercury::new();
                let connection = remote_chat(&mut app, &base).await;
                for (command, correction) in [
                    ("/steer use the existing parser", "use the existing parser"),
                    ("/s use the existing parser", "use the existing parser"),
                    ("/steer /skills", "/skills"),
                    ("/s /skills", "/skills"),
                ] {
                    app.composer = text_editor::Content::with_text(command);
                    let task = app.update(Message::Send);
                    let response = task_message(task).await;
                    let request = received.recv().await.unwrap();
                    assert_eq!(
                        request["method"], "session.steer",
                        "steering must not queue an ordinary prompt"
                    );
                    assert_eq!(request["params"]["session_id"], "steer-chat");
                    assert_eq!(request["params"]["text"], correction);
                    assert_eq!(request["params"]["execution_generation"], 7);
                    assert!(request["params"]["request_id"].is_string());
                    for forbidden in [
                        "queued",
                        "submission_id",
                        "interrupt_admission_id",
                        "attachments",
                    ] {
                        assert!(
                            request["params"].get(forbidden).is_none(),
                            "steering carried {forbidden}"
                        );
                    }
                    assert_eq!(
                        app.composer.text().trim(),
                        command,
                        "the command stays until acceptance"
                    );
                    assert!(app.chat.pending_submission_for_test().is_none());
                    drop(app.update(response));
                    assert!(app.composer.text().trim().is_empty());
                    assert!(app.running);
                }
                assert!(
                    received.try_recv().is_err(),
                    "steering must not send a fallback request"
                );
                connection.close();
                server.abort();
            });
    });
}

fn isolated_async<F: std::future::Future<Output = ()>>(test: impl FnOnce() -> F) {
    crate::interaction_tests::isolated_ui_test(|| {
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(test());
    });
}

fn attach_draft(app: &mut Mercury) -> mercury_engine::Attachment {
    let directory = &app.current.as_ref().unwrap().directory;
    let file = mercury_engine::Attachment::capture_bytes(
        directory,
        "notes.txt".into(),
        b"keep this original",
    )
    .unwrap();
    app.draft_files
        .replace(directory, vec![file.clone()])
        .unwrap();
    app.save_draft().unwrap();
    file
}

#[test]
fn queue_alias_ordinary_followup_and_interrupt_keep_their_admission_routes() {
    isolated_async(|| async {
        let (base, mut received, _reply, server) = gateway_fixture().await;
        let (mut app, _) = Mercury::new();
        let connection = remote_chat(&mut app, &base).await;
        for command in ["/queue later", "/q later", "later"] {
            app.composer = text_editor::Content::with_text(command);
            let task = app.update(Message::Send);
            let result = task_message(task).await;
            let request = received.recv().await.unwrap();
            assert_eq!(request["method"], "prompt.submit");
            assert_eq!(request["params"]["text"], "later");
            assert_eq!(request["params"]["queued"], true);
            assert!(request["params"]["submission_id"].is_string());
            assert!(request["params"].get("interrupt_admission_id").is_none());
            drop(app.update(result));
        }
        app.composer = text_editor::Content::with_text("replace now");
        let task = app.update(Message::Submit(Delivery::Interrupt));
        let result = task_message(task).await;
        let request = received.recv().await.unwrap();
        assert_eq!(request["method"], "prompt.submit");
        assert_eq!(
            request["params"]["interrupt_admission_id"],
            "running-admission"
        );
        assert_eq!(request["params"]["text"], "replace now");
        assert!(request["params"].get("queued").is_none());
        drop(app.update(result));
        assert!(app.draft_files.files.is_empty());
        assert!(app.composer.text().trim().is_empty());
        assert!(received.try_recv().is_err());
        connection.close();
        server.abort();
    });
}

#[test]
fn steering_refuses_blank_idle_loading_and_attached_drafts_without_rewriting_them() {
    isolated_async(|| async {
        let (base, mut received, _reply, server) = gateway_fixture().await;
        let (mut app, _) = Mercury::new();
        let connection = remote_chat(&mut app, &base).await;
        for command in ["/steer", "/s   "] {
            app.composer = text_editor::Content::with_text(command);
            assert_refused_send(&mut app).await;
            assert_eq!(app.composer.text().trim(), command.trim());
            assert_eq!(app.banner.as_ref().unwrap().text, "Use /steer <message>.");
        }
        app.composer = text_editor::Content::with_text("/steer keep this");
        app.running = false;
        assert_refused_send(&mut app).await;
        app.running = true;
        app.chat.ready = false;
        assert_refused_send(&mut app).await;
        app.chat.ready = true;
        let file = attach_draft(&mut app);
        assert_refused_send(&mut app).await;
        assert!(app.banner.as_ref().unwrap().text.contains("text only"));
        assert_eq!(app.composer.text().trim(), "/steer keep this");
        assert_eq!(app.draft_files.files, vec![file.clone()]);
        assert_eq!(
            attachments::DraftFiles::load(&app.current.as_ref().unwrap().directory)
                .unwrap()
                .files,
            vec![file]
        );
        app.draft_files.files.clear();
        app.draft_files.pending = 1;
        assert_refused_send(&mut app).await;
        assert_eq!(app.draft_files.pending, 1);
        app.draft_files.pending = 0;
        app.draft_files.picking = Some(("steer-chat".into(), app.run_id));
        let task = crate::slash::run_with_origin(&mut app, "/s keep this", true).unwrap();
        assert!(iced_runtime::task::into_stream(task).is_none());
        assert!(app.draft_files.picking.is_some());
        assert!(received.try_recv().is_err());
        connection.close();
        server.abort();
    });
}

#[test]
fn a_rejected_correction_keeps_the_command_and_retries_its_identity_without_queueing() {
    isolated_async(|| async {
        let (base, mut received, reply, server) = gateway_fixture().await;
        let (mut app, _) = Mercury::new();
        let connection = remote_chat(&mut app, &base).await;
        app.composer = text_editor::Content::with_text("/s retry correction");
        let mut identity = None;
        for reason in [
            "stale_generation",
            "correction_unavailable",
            "permission_denied",
            "unsupported",
        ] {
            *reply.lock().unwrap() =
                Some(json!({"error":{"code":4001,"message":reason,"data":{"reason":reason}}}));
            let task = app.update(Message::Send);
            assert_refused_send(&mut app).await;
            let result = task_message(task).await;
            let request = received.recv().await.unwrap();
            assert_eq!(request["method"], "session.steer");
            let id = request["params"]["request_id"].clone();
            assert_eq!(&*identity.get_or_insert_with(|| id.clone()), &id);
            drop(app.update(result));
            assert_eq!(app.composer.text().trim(), "/s retry correction");
            assert!(app.banner.as_ref().unwrap().error);
            assert!(app.banner.as_ref().unwrap().text.contains(reason));
            assert!(app.chat.pending.is_none() && !app.chat.submitting);
            assert!(
                received.try_recv().is_err(),
                "a refusal must never fall back to admission"
            );
        }
        *reply.lock().unwrap() = None;
        let task = app.update(Message::Send);
        let result = task_message(task).await;
        assert_eq!(
            received.recv().await.unwrap()["params"]["request_id"],
            identity.unwrap()
        );
        drop(app.update(result));
        assert!(app.composer.text().trim().is_empty());
        connection.close();
        server.abort();
    });
}

#[test]
fn unconfirmed_receipts_preserve_the_draft_and_an_old_reply_cannot_settle_a_new_request() {
    isolated_async(|| async {
        let (base, mut received, reply, server) = gateway_fixture().await;
        let (mut app, _) = Mercury::new();
        let connection = remote_chat(&mut app, &base).await;
        app.composer = text_editor::Content::with_text("/steer keep me");
        for value in [
            json!({"status":"queued","execution_generation":7}),
            json!({"status":"accepted","execution_generation":8}),
        ] {
            *reply.lock().unwrap() = Some(json!({"result":value}));
            let task = app.update(Message::Send);
            let result = task_message(task).await;
            assert_eq!(received.recv().await.unwrap()["method"], "session.steer");
            drop(app.update(result));
            assert_eq!(app.composer.text().trim(), "/steer keep me");
            assert!(app.banner.as_ref().unwrap().error);
        }
        *reply.lock().unwrap() = None;
        let task = app.update(Message::Send);
        let old = task_message(task).await;
        let first_id = received.recv().await.unwrap()["params"]["request_id"].clone();
        drop(app.update(old.clone()));
        app.composer = text_editor::Content::with_text("/steer new correction");
        let task = app.update(Message::Send);
        drop(app.update(old));
        assert_eq!(app.composer.text().trim(), "/steer new correction");
        let result = task_message(task).await;
        assert_ne!(
            received.recv().await.unwrap()["params"]["request_id"],
            first_id
        );
        drop(app.update(result));
        assert!(app.composer.text().trim().is_empty());
        connection.close();
        server.abort();
    });
}

#[test]
fn accepting_a_correction_never_consumes_an_edited_draft_or_new_attachment() {
    isolated_async(|| async {
        let (base, mut received, _reply, server) = gateway_fixture().await;
        let (mut app, _) = Mercury::new();
        let connection = remote_chat(&mut app, &base).await;
        let command = "/steer original correction";
        app.composer = text_editor::Content::with_text(command);
        let task = app.update(Message::Send);
        let result = task_message(task).await;
        received.recv().await.unwrap();
        // Editing and restoring identical text is still a newer composer revision.
        for words in ["different draft", command] {
            drop(app.update(Message::ComposerSelectAll));
            drop(app.update(Message::Edit(text_editor::Action::Edit(
                text_editor::Edit::Paste(Arc::new(words.into())),
            ))));
        }
        let revision = app.draft_revision;
        drop(app.update(result));
        assert_eq!(app.composer.text().trim(), command);
        assert_eq!(app.draft_revision, revision);
        let task = app.update(Message::Send);
        let result = task_message(task).await;
        received.recv().await.unwrap();
        let file = attach_draft(&mut app);
        drop(app.update(Message::ComposerSelectAll));
        let selection = app.composer.selection();
        drop(app.update(result));
        assert_eq!(app.composer.text().trim(), command);
        assert_eq!(app.composer.selection(), selection);
        assert_eq!(app.draft_files.files, vec![file]);
        assert!(app.running && app.chat.pending.is_none());
        connection.close();
        server.abort();
    });
}

#[test]
fn non_composer_steering_leaves_the_main_draft_and_attachments_alone() {
    isolated_async(|| async {
        let (base, mut received, _reply, server) = gateway_fixture().await;
        let (mut app, _) = Mercury::new();
        let connection = remote_chat(&mut app, &base).await;
        app.composer = text_editor::Content::with_text("unrelated draft");
        let file = attach_draft(&mut app);
        let task =
            crate::slash::run_with_origin(&mut app, "/s correction from elsewhere", false).unwrap();
        let result = task_message(task).await;
        let request = received.recv().await.unwrap();
        assert_eq!(request["method"], "session.steer");
        assert_eq!(request["params"]["text"], "correction from elsewhere");
        assert!(request["params"].get("attachments").is_none());
        drop(app.update(result));
        assert_eq!(app.composer.text().trim(), "unrelated draft");
        assert_eq!(app.draft_files.files, vec![file]);
        connection.close();
        server.abort();
    });
}

#[test]
fn delayed_steering_replies_cannot_touch_another_chat_profile_connection_or_generation() {
    isolated_async(|| async {
        let (base, mut received, _reply, server) = gateway_fixture().await;
        let (mut app, _) = Mercury::new();
        let library = app.library.clone();
        for change in [
            "chat",
            "profile",
            "connection",
            "route",
            "generation",
            "terminal",
        ] {
            app.library = library.clone();
            let connection = remote_chat(&mut app, &base).await;
            app.composer = text_editor::Content::with_text("/steer old correction");
            let task = app.update(Message::Send);
            let result = task_message(task).await;
            received.recv().await.unwrap();
            let other_profile = tempfile::tempdir().unwrap();
            match change {
                "chat" => {
                    let root = app.library.as_ref().unwrap().root();
                    let other = remote::remote_summary(
                        root,
                        &connection.route.view_key().unwrap(),
                        &json!({"id":"other-chat"}),
                    )
                    .unwrap();
                    app.sessions.push(other);
                    drop(app.update(Message::SelectChat("other-chat".into())));
                }
                "profile" => {
                    app.library =
                        Some(mercury_library::Library::open(other_profile.path()).unwrap())
                }
                "connection" => {
                    app.chat.connection = Some(remote::Connection::new(
                        app.library.as_ref().unwrap().root().to_owned(),
                        connection.route.clone(),
                        app.config.clone(),
                    ))
                }
                "route" => app.connections.config.mode = connections::Mode::Local,
                "generation" => app.chat.generation = 8,
                "terminal" => {
                    drop(app.update(Message::Gateway(app.run_id, remote::Update::Event(json!({
                        "type":"message.complete","execution_generation":7,"payload":{"status":"complete"},
                    })))));
                }
                _ => unreachable!(),
            }
            app.composer = text_editor::Content::with_text("new draft");
            let file = attach_draft(&mut app);
            app.note("new selection notice");
            drop(app.update(result));
            assert_eq!(app.composer.text().trim(), "new draft", "{change}");
            assert_eq!(app.draft_files.files, vec![file], "{change}");
            if matches!(change, "generation" | "terminal") {
                assert!(
                    app.banner
                        .as_ref()
                        .unwrap()
                        .text
                        .contains("changed before steering")
                );
            } else {
                assert_eq!(
                    app.banner.as_ref().unwrap().text,
                    "new selection notice",
                    "{change}"
                );
            }
            assert!(app.chat.pending.is_none() && !app.chat.submitting);
            app.draft_files = Default::default();
            connection.close();
        }
        server.abort();
    });
}

#[test]
fn a_chat_switch_connection_reset_or_terminal_frame_retires_unpolled_steering() {
    isolated_async(|| async {
        let (base, mut received, _reply, server) = gateway_fixture().await;
        let (mut app, _) = Mercury::new();
        for change in ["chat", "connection", "terminal", "snapshot"] {
            let connection = remote_chat(&mut app, &base).await;
            app.composer = text_editor::Content::with_text("/steer not sent yet");
            let task = app.update(Message::Send);
            match change {
                "chat" => {
                    let other = remote::remote_summary(app.library.as_ref().unwrap().root(),
                        &connection.route.view_key().unwrap(), &json!({"id":"switched-chat"})).unwrap();
                    app.sessions.push(other);
                    drop(app.update(Message::SelectChat("switched-chat".into())));
                }
                "connection" => app.reset_gateway_connection(),
                "terminal" => drop(app.update(Message::Gateway(app.run_id, remote::Update::Event(json!({
                    "type":"message.complete","execution_generation":7,"payload":{"status":"complete"},
                }))))),
                "snapshot" => drop(app.gateway_update(remote::Update::snapshot(json!({
                    "session_id":"steer-chat","messages":[],"info":{},"running":true,"execution_generation":8,
                })))),
                _ => unreachable!(),
            }
            app.composer = text_editor::Content::with_text("preserved after change");
            let result = task_message(task).await;
            drop(app.update(result));
            assert!(
                received.try_recv().is_err(),
                "{change} must cancel before wire dispatch"
            );
            assert_eq!(app.composer.text().trim(), "preserved after change");
            connection.close();
        }
        server.abort();
    });
}

#[test]
fn a_closed_or_unselected_connection_never_redirects_steering() {
    isolated_async(|| async {
        let (base, mut received, _reply, server) = gateway_fixture().await;
        let (mut app, _) = Mercury::new();
        for change in ["closed", "unselected", "no-session"] {
            let connection = remote_chat(&mut app, &base).await;
            app.composer = text_editor::Content::with_text("/steer keep correction");
            match change {
                "closed" => connection.close(),
                "unselected" => app.connections.config.mode = connections::Mode::Local,
                "no-session" => app.chat.sid = None,
                _ => unreachable!(),
            }
            assert_refused_send(&mut app).await;
            assert_eq!(app.composer.text().trim(), "/steer keep correction");
            assert!(app.banner.as_ref().unwrap().text.contains("draft was kept"));
            assert!(
                received.try_recv().is_err(),
                "{change} must never reconnect, resume or submit"
            );
            connection.close();
            if let Some(connection) = app.chat.connection() {
                connection.close();
            }
        }
        server.abort();
    });
}

#[test]
fn an_open_stock_transport_refuses_steering_before_any_wire_request() {
    isolated_async(|| async {
        let (base, mut received, _reply, server) = gateway_fixture().await;
        let (mut app, _) = Mercury::new();
        let connection = remote_chat(&mut app, &base).await;
        let mut route = connection.route.clone();
        let remote::Route::Remote { stock_base, .. } = &mut route else {
            panic!("the fixture must provide a remote route");
        };
        *stock_base = Some(base.clone());
        let stock = remote::Connection::new(
            app.library.as_ref().unwrap().root().to_owned(),
            route,
            app.config.clone(),
        );
        stock.connect().await.unwrap();
        assert!(
            stock.is_open(),
            "a disconnected socket must not mask the stock guard"
        );
        assert!(stock.is_stock());
        let cancel = CancellationToken::new();
        let error = stock
            .steer_request("steer-chat", 7, "keep correction", "stock-refusal", &cancel)
            .await
            .unwrap_err();
        assert!(error.contains("Steering is unavailable"));
        assert!(
            received.try_recv().is_err(),
            "stock steering must stop before any RPC"
        );
        stock.close();
        connection.close();
        server.abort();
    });
}

#[test]
fn a_lost_steering_acknowledgement_keeps_the_draft_without_redial_or_admission() {
    isolated_async(|| async {
        let (base, mut received, reply, server) = gateway_fixture().await;
        let (mut app, _) = Mercury::new();
        let connection = remote_chat(&mut app, &base).await;
        app.composer = text_editor::Content::with_text("/steer uncertain correction");
        *reply.lock().unwrap() = Some(json!({"disconnect":true}));
        let task = app.update(Message::Send);
        let response = task_message(task).await;
        let request = received.recv().await.unwrap();
        assert_eq!(request["method"], "session.steer");
        drop(app.update(response));
        assert!(app.banner.as_ref().unwrap().error);
        assert_eq!(app.composer.text().trim(), "/steer uncertain correction");
        assert!(!connection.is_open());
        assert_refused_send(&mut app).await;
        assert!(received.try_recv().is_err());
        assert!(app.chat.pending.is_none() && !app.chat.submitting);
        connection.close();
        server.abort();
    });
}

#[path = "steering_tests/native_tests.rs"]
mod native;
