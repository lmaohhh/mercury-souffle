use super::*;
use crate::{Config, Mercury, Message, remote};
use axum::{Json, Router, http::header, routing::post};
use mercury_engine::{managed_skills::Store, settings::ProfileSettings};
use iced::futures::StreamExt;
use serde_json::{Value, json};
use std::{sync::Mutex, time::Duration};

#[test]
fn request_retries_and_picker_state_are_scoped_to_the_connection_and_chat() {
    let root = tempfile::tempdir().unwrap();
    let connection =
        || remote::Connection::new(root.path().into(), remote::Route::Local, Config::default());
    let first = connection();
    let second = connection();
    let mut state = State::default();
    let begin = |state: &mut State, conn: &Arc<remote::Connection>, id: &str| {
        state.begin_skill_request(conn.clone(), Some(id.into()), "/learn".into(), true)
    };
    let id = begin(&mut state, &first, "one").unwrap();
    state.fail_skill_request("unrelated");
    assert!(begin(&mut state, &first, "one").is_err());
    state.fail_skill_request(&id);
    assert_eq!(begin(&mut state, &first, "one").unwrap(), id);
    let changed = begin(&mut state, &first, "two").unwrap();
    assert_ne!(changed, id);
    let changed_again = begin(&mut state, &second, "two").unwrap();
    assert_ne!(changed_again, changed);
    state.index = 2;
    state.dismissed_for = Some("/le".into());
    state.catalog_profile = Some("profile".into());
    state.catalog.push(Item {
        name: "/example".into(),
        description: String::new(),
        group: "Plugins",
    });
    state.plugin_no_args.insert("/example".into());
    state.reset_picker();
    assert_eq!(state.index, 0);
    assert!(state.dismissed_for.is_none());
    assert!(state.skill_request.is_some());
    state.invalidate();
    assert!(state.skill_request.is_none());
    assert!(
        state.catalog_profile.is_none()
            && state.catalog.is_empty()
            && state.plugin_no_args.is_empty()
    );
}

#[test]
fn command_catalog_loads_are_cached_and_profile_bound() {
    let mut state = State::default();
    let first = state.begin_catalog_request("profile-a", false).expect("first lookup starts");
    assert!(state.begin_catalog_request("profile-a", false).is_none(), "in-flight lookups deduplicate");
    assert!(state.finish_catalog_request("profile-a", first, true));
    assert!(state.catalog_loaded, "an empty successful catalog is still loaded");
    assert!(state.begin_catalog_request("profile-a", false).is_none(), "loaded catalogs are reused");

    let second = state.begin_catalog_request("profile-b", false).expect("a new profile starts a lookup");
    assert!(!state.finish_catalog_request("profile-a", first, true), "late replies from the old profile are ignored");
    assert!(state.finish_catalog_request("profile-b", second, true));

    let failed_refresh = state.begin_catalog_request("profile-b", true).expect("forced lifecycle refresh starts");
    assert!(state.finish_catalog_request("profile-b", failed_refresh, false));
    assert!(state.begin_catalog_request("profile-b", false).is_none(), "failed work does not retry on every keystroke");
    assert!(state.begin_catalog_request("profile-b", true).is_some(), "a later explicit refresh retries the failure");
}

#[test]
fn command_catalog_tasks_deduplicate_through_prepare_and_reuse_empty_results() {
    crate::interaction_tests::isolated_ui_test(|| {
        let (mut app, boot) = Mercury::new();
        drop(boot);
        let first = prepare(&mut app, false);
        let profile = app.slash.catalog_profile.clone().expect("route/profile is captured");
        let request_id = app.slash.catalog_loading.expect("catalog request is in flight");
        assert!(iced_runtime::task::into_stream(first).is_some(), "the first prepare schedules catalog work");

        let _duplicate = prepare(&mut app, false);
        assert_eq!(app.slash.catalog_loading, Some(request_id));
        assert_eq!(app.slash.catalog_generation, request_id, "the duplicate did not schedule another RPC");

        let _ = update(
            &mut app,
            Action::CatalogLoaded(profile, request_id, Ok(json!({"commands": {}, "plugin_commands": {}}))),
        );
        assert!(app.slash.catalog_loaded, "a successful empty result is cached");
        let _cached = prepare(&mut app, false);
        assert_eq!(app.slash.catalog_generation, request_id, "a cached empty result is reused");
    });
}

#[test]
fn skill_candidate_loads_are_deduplicated_and_profile_bound() {
    let mut state = State::default();
    let first = state.begin_skill_catalog("profile-a", false).expect("first lookup starts");
    assert!(state.begin_skill_catalog("profile-a", false).is_none(), "in-flight lookups deduplicate");
    assert!(state.finish_skill_catalog("profile-a", first));
    assert!(state.skills_loaded, "an empty successful catalog is still loaded");
    assert!(state.begin_skill_catalog("profile-a", false).is_none(), "loaded candidates are reused");

    let second = state.begin_skill_catalog("profile-b", false).expect("a new profile starts a lookup");
    assert!(!state.finish_skill_catalog("profile-a", first), "late replies from the old profile are ignored");
    assert!(state.finish_skill_catalog("profile-b", second));
}

#[test]
fn slash_completions_can_render_preloaded_skill_candidates() {
    crate::interaction_tests::isolated_ui_test(|| {
        let (mut app, _boot) = Mercury::new();
        app.composer = text_editor::Content::with_text("/exa");
        app.slash.skills = vec![Item {
            name: "/example".into(),
            description: "Skill".into(),
            group: "Skills",
        }];

        assert!(items(&app).iter().any(|item| item.name == "/example"));
    });
}

#[test]
fn dynamic_skill_submission_is_deferred_and_stale_results_preserve_the_new_draft() {
    crate::interaction_tests::isolated_ui_test(|| {
        let (mut app, _boot) = Mercury::new();
        let command = "/procedure keep this draft";
        app.composer = text_editor::Content::with_text(command);

        let task = run_with_origin(&mut app, command, true).expect("slash input is handled");
        assert!(iced_runtime::task::into_stream(task).is_some(), "skill resolution is asynchronous");
        assert_eq!(app.composer.text().trim(), command, "resolution does not rewrite the draft");
        let request_id = app.slash.pending_dispatch.as_ref().expect("lookup is tracked").request_id;

        app.composer = text_editor::Content::with_text("a newer draft");
        let followup = update(&mut app, Action::SkillDispatchFinished(request_id, Some("example/procedure".into())));
        assert!(iced_runtime::task::into_stream(followup).is_none(), "a stale result dispatches nothing");
        assert_eq!(app.composer.text(), "a newer draft");
        assert!(app.banner.is_none());
    });
}

#[test]
fn dynamic_skill_resolution_requires_an_installed_enabled_skill() {
    crate::interaction_tests::isolated_ui_test(|| {
        let (app, _boot) = Mercury::new();
        let root = app.library.as_ref().unwrap().root();
        let id = "example/notes".to_owned();
        mercury_engine::skill_catalog::put_documents(root, "example/", vec![(id.clone(), "Notes".into())]).unwrap();
        assert_eq!(installed_skill_id(root, "notes"), Some(id.clone()));

        mercury_engine::skill_catalog::enable(root, &id, false).unwrap();
        assert_eq!(installed_skill_id(root, "notes"), None, "a cached suggestion cannot bypass current disabled state");
    });
}

#[test]
fn capability_status_changes_cancel_pending_dynamic_skill_dispatch() {
    crate::interaction_tests::isolated_ui_test(|| {
        let (mut app, _boot) = Mercury::new();
        let root = app.library.as_ref().unwrap().root().to_owned();
        let id = "example/procedure".to_owned();
        mercury_engine::skill_catalog::put_documents(&root, "example/", vec![(id.clone(), SKILL.into())]).unwrap();
        let command = "/procedure keep this draft";
        app.composer = text_editor::Content::with_text(command);
        let task = run_with_origin(&mut app, command, true).expect("slash input is handled");
        let request_id = app.slash.pending_dispatch.as_ref().expect("lookup is tracked").request_id;
        drop(task);

        mercury_engine::skill_catalog::enable(&root, &id, false).unwrap();
        let status = mercury_engine::skill_catalog::status(&root).unwrap();
        skills_updated(&mut app.slash, &root, &status);
        let followup = update(&mut app, Action::SkillDispatchFinished(request_id, Some(id)));
        assert!(iced_runtime::task::into_stream(followup).is_none(), "disabled capability state cancels the late result");
        assert_eq!(app.composer.text().trim(), command);
        assert!(app.banner.is_none());
    });
}

#[test]
fn dynamic_skill_results_are_dropped_after_the_selected_route_changes() {
    crate::interaction_tests::isolated_ui_test(|| {
        let (mut app, _boot) = Mercury::new();
        let command = "/procedure keep this draft";
        app.composer = text_editor::Content::with_text(command);
        let task = run_with_origin(&mut app, command, true).expect("slash input is handled");
        let request_id = app.slash.pending_dispatch.as_ref().expect("lookup is tracked").request_id;
        drop(task);

        app.connections.config.mode = crate::connections::Mode::Remote;
        let followup = update(&mut app, Action::SkillDispatchFinished(request_id, Some("example/procedure".into())));
        assert!(iced_runtime::task::into_stream(followup).is_none(), "a reply from the old route dispatches nothing");
        assert_eq!(app.composer.text().trim(), command);
        assert!(app.banner.is_none());
    });
}

#[test]
fn unresolved_dynamic_skill_submission_preserves_the_exact_composer_draft() {
    crate::interaction_tests::isolated_ui_test(|| {
        let (mut app, _boot) = Mercury::new();
        let command = "/not-installed keep this text";
        app.composer = text_editor::Content::with_text(command);
        let task = run_with_origin(&mut app, command, true).expect("slash input is handled");
        let request_id = app.slash.pending_dispatch.as_ref().expect("lookup is tracked").request_id;
        drop(task);

        let _ = update(&mut app, Action::SkillDispatchFinished(request_id, None));
        assert_eq!(app.composer.text().trim(), command);
        assert!(app.banner.as_ref().is_some_and(|banner| banner.error));
    });
}

#[test]
fn skill_errors_restore_only_an_empty_current_composer_submission() {
    crate::interaction_tests::isolated_ui_test(|| {
        let (mut app, _boot) = Mercury::new();
        let summary = app.library.as_ref().unwrap().create_session(None, None).unwrap();
        app.open_gateway_chat(summary.clone());
        app.chat.ready = true;
        let connection = app.chat.connection().unwrap();
        for (current, from_composer, draft, expected) in [
            (true, true, "", "/learn"),
            (true, true, "next question", "next question"),
            (true, false, "", ""),
            (false, true, "", ""),
        ] {
            app.composer = text_editor::Content::with_text(draft);
            app.banner = None;
            let id = app
                .slash
                .begin_skill_request(
                    connection.clone(),
                    Some(summary.id.clone()),
                    "/learn".into(),
                    from_composer,
                )
                .unwrap();
            let epoch = if current {
                app.run_id
            } else {
                app.run_id.wrapping_add(1)
            };
            let _ = update(
                &mut app,
                Action::SkillFinished(
                    connection.clone(),
                    summary.id.clone(),
                    epoch,
                    id,
                    Err("draft failed".into()),
                ),
            );
            assert_eq!(app.composer.text().trim(), expected);
            assert_eq!(app.banner.is_some(), current);
        }
    });
}

const SKILL: &str =
    "---\nname: procedure\ndescription: A reusable procedure\n---\nFollow these steps.\n";

async fn finish(app: &mut Mercury, task: Task<Message>, lose_reply: bool) -> Value {
    tokio::time::timeout(Duration::from_secs(15), async {
        let mut streams = iced::futures::stream::SelectAll::new();
        streams.push(iced_runtime::task::into_stream(task).expect("the command must dispatch"));
        while let Some(action) = streams.next().await {
            if let iced_runtime::Action::Output(message) = action {
                match message {
                    Message::Slash(Action::SkillFinished(
                        connection,
                        session,
                        epoch,
                        id,
                        result,
                    )) => {
                        let value = result.expect("the private command should succeed");
                        let delivered = if lose_reply {
                            Err("The command response was lost".into())
                        } else {
                            Ok(value.clone())
                        };
                        drop(app.update(Message::Slash(Action::SkillFinished(
                            connection, session, epoch, id, delivered,
                        ))));
                        return value;
                    }
                    other => {
                        if let Some(stream) = iced_runtime::task::into_stream(app.update(other)) { streams.push(stream); }
                    }
                }
            }
        }
        panic!("the command did not return a managed draft");
    })
    .await
    .expect("the managed command timed out")
}

#[test]
fn desktop_learning_stages_reviews_preserves_arguments_and_replays_a_lost_reply() {
    crate::interaction_tests::isolated_ui_test(|| {
        tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap().block_on(async {
            let (mut app, boot) = Mercury::new();
            drop(boot);
            drop(app.gateway_update(remote::Update::Created(Err("Startup is deferred by this fixture".into()))));
            let root = app.library.as_ref().unwrap().root().to_owned();
            std::fs::write(root.join("source.txt"), "Selected procedure material").unwrap();
            ProfileSettings::update(&root, &serde_json::Map::from_iter([
                ("skill_tools".into(), json!(true)), ("approval_mode".into(), json!("off")),
            ])).unwrap();
            let requests = Arc::new(Mutex::new(Vec::<Value>::new()));
            let captured = requests.clone();
            let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
            let address = listener.local_addr().unwrap();
            let provider = tokio::spawn(async move {
                axum::serve(listener, Router::new().route("/v1/chat/completions", post(move |Json(request): Json<Value>| {
                    let captured = captured.clone();
                    async move {
                        let text = request["messages"].as_array().unwrap().last().unwrap()["content"].as_str().unwrap();
                        let draft = serde_json::from_str::<Value>(text).ok().filter(|value| value["task"].is_string());
                        let answer = if let Some(draft) = draft {
                            assert!(request["tools"].is_null() || request["tools"].as_array().is_some_and(Vec::is_empty));
                            captured.lock().unwrap().push(draft.clone());
                            let action = if draft["task"] == "learn" { "create" } else { "edit" };
                            let content = if action == "edit" { format!("{SKILL}\nSort the report first.\n") } else { SKILL.to_owned() };
                            json!({"operations":[{"name":"procedure","action":action,"files":[{"action":"put","path":"SKILL.md","content":content}]}]}).to_string()
                        } else {
                            "Sort the report before summarizing it.".to_owned()
                        };
                        let frame = json!({"choices":[{"index":0,"delta":{"content":answer},"finish_reason":"stop"}]});
                        ([(header::CONTENT_TYPE,"text/event-stream")], format!("data: {frame}\n\ndata: [DONE]\n\n"))
                    }
                }))).await.unwrap();
            });
            let config = Config { base_url: format!("http://{address}/v1"), model: "draft-fixture".into(), api_key: String::new(), ..Default::default() };
            let host = mercury_gateway::GatewayHost::bind("127.0.0.1:0".parse().unwrap()).await.unwrap();
            host.start_profile(mercury_gateway::GatewayConfig::new(&root, config.clone())).await.unwrap();
            app.config = config;
            app.project = Some(app.library.as_ref().unwrap().add_project(&root).unwrap());

            let command = "/learn selected text @file:source.txt\nLiteral example @file:missing.txt";
            app.composer = text_editor::Content::with_text(command);
            let task = app.update(Message::Send);
            let first = finish(&mut app, task, true).await;
            let connection = app.chat.connection().unwrap();
            let session_id = app.current.as_ref().unwrap().id.clone();
            assert_eq!(app.composer.text().trim(), command);
            assert_eq!(requests.lock().unwrap().len(), 1);
            assert!(requests.lock().unwrap()[0]["source"]["references"].as_str().unwrap().contains("Selected procedure material"));
            let task = app.update(Message::Send);
            let replay = finish(&mut app, task, false).await;
            assert_eq!(replay["result"]["review"], first["result"]["review"]);
            assert_eq!(requests.lock().unwrap().len(), 1, "retry must reuse the retained review");
            assert!(app.composer.text().trim().is_empty());
            let store = Store::new(&root);
            assert_eq!(store.reviews().unwrap().len(), 1);
            assert!(store.list(false).unwrap().is_empty(), "drafting does not approve a skill");
            assert_eq!(connection.request("session.history", json!({"session_id":session_id})).await.unwrap()["count"], 0);
            let review = &first["result"]["review"];
            let banner = &app.banner.as_ref().unwrap().text;
            assert!(banner.contains(review["id"].as_str().unwrap()) && banner.contains(review["revision"].as_str().unwrap()));
            connection.request("skill.review.approve", json!({"proposal_id":review["id"],"expected_revision":review["revision"]})).await.unwrap();
            connection.request("prompt.submit", json!({"session_id":session_id,"submission_id":"completed-work","text":"Explain how to summarize this report."})).await.unwrap();
            let snapshot = tokio::time::timeout(Duration::from_secs(15), async {
                loop {
                    let snapshot = connection.request("session.resume", json!({"session_id":session_id})).await.unwrap();
                    if snapshot["native_history"]["turns"][0]["status"]["state"] == "complete" { break snapshot; }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            }).await.unwrap();
            drop(app.gateway_update(remote::Update::snapshot(snapshot)));
            let history = app.history.clone();
            app.composer = text_editor::Content::with_text("/refine --skill procedure keep the sorting step");
            let task = app.update(Message::Send);
            app.composer = text_editor::Content::with_text("A separate draft typed while learning");
            let refined = finish(&mut app, task, false).await;
            assert_eq!(app.composer.text().trim(), "A separate draft typed while learning");
            assert_eq!(app.history, history);
            assert_eq!(refined["result"]["status"], "pending");
            let detail = store.review(refined["result"]["review"]["id"].as_str().unwrap()).unwrap();
            assert_eq!(detail.changes[0].base_revision, Some(1));
            {
                let captured = requests.lock().unwrap();
                assert_eq!(captured.len(), 2);
                assert_eq!(captured[1]["source"]["focus"], "keep the sorting step");
                assert_eq!(captured[1]["target"]["name"], "procedure");
                assert!(captured[1]["source"]["completed_work"].to_string().contains("Sort the report"));
            }
            connection.close();
            host.shutdown().await.unwrap();
            provider.abort();
        });
    });
}

#[test]
fn detached_skill_results_leave_the_composer_and_remote_authority_alone() {
    crate::interaction_tests::isolated_ui_test(|| {
        let (mut app, boot) = Mercury::new();
        drop(boot);
        let summary = app
            .library
            .as_ref()
            .unwrap()
            .create_session(None, None)
            .unwrap();
        app.open_gateway_chat(summary.clone());
        app.chat.ready = true;
        let connection = app.chat.connection().unwrap();
        app.composer = text_editor::Content::with_text("Unrelated draft");
        drop(run_with_origin(&mut app, "/refine --skill procedure selected focus", false).unwrap());
        let request_id = app.slash.skill_request.as_ref().unwrap().request_id.clone();
        let epoch = app.run_id;
        drop(update(
            &mut app,
            Action::SkillFinished(
                connection,
                summary.id,
                epoch,
                request_id,
                Ok(
                    json!({"result":{"review":{"id":"review-1","revision":"review-1:1","status":"pending"}}}),
                ),
            ),
        ));
        assert_eq!(app.composer.text().trim(), "Unrelated draft");
        assert!(app.history.turns.is_empty());

        let root = app.library.as_ref().unwrap().root().to_owned();
        app.connections.config.mode = super::super::connections::Mode::Remote;
        app.connections.config.url = "http://127.0.0.1:1".into();
        super::super::connections::save_test_token(&root, "http://127.0.0.1:1", "fixture-token")
            .unwrap();
        drop(run_with_origin(&mut app, "/learn selected material", false).unwrap());
        assert_eq!(app.composer.text().trim(), "Unrelated draft");
        assert!(app.history.turns.is_empty());
        assert!(app.slash.skill_request.is_none());
        assert!(app.banner.as_ref().unwrap().text.contains("private local"));
    });
}
