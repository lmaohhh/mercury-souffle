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
    state.scope = Some(Scope { root: "profile".into(), route: Some("local".into()) });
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
        state.scope.is_none()
            && state.catalog.is_empty()
            && state.plugin_no_args.is_empty()
    );
}

#[test]
fn command_catalog_loads_are_cached_and_profile_bound() {
    let mut state = State::default();
    let first_scope = Scope { root: "a".into(), route: Some("local".into()) };
    let second_scope = Scope { root: "b".into(), ..first_scope.clone() };
    state.bind(&first_scope);
    let first = state.commands.begin(Request::Lazy).unwrap();
    assert!(state.commands.begin(Request::Reopen).is_none());
    assert!(matches!(state.commands.finish(first, true), Some(Phase::Ready(_))));
    assert!(state.commands.begin(Request::Reopen).is_none());
    state.bind(&second_scope);
    let second = state.commands.begin(Request::Lazy).expect("new profile");
    assert!(state.commands.finish(first, true).is_none());
    assert!(matches!(state.commands.finish(second, true), Some(Phase::Ready(_))));
    let failed = state.commands.begin(Request::Refresh).unwrap();
    assert!(matches!(state.commands.finish(failed, false), Some(Phase::Failed)));
    assert!(state.commands.begin(Request::Lazy).is_none());
    assert!(state.commands.begin(Request::Reopen).is_some());
}

#[test]
fn command_catalog_tasks_deduplicate_through_prepare_and_reuse_empty_results() {
    crate::interaction_tests::isolated_ui_test(|| {
        let (mut app, _boot) = Mercury::new();
        fixture_chat(&mut app);
        let first = prepare(&mut app, false);
        let profile = app.slash.scope.clone().expect("route/profile is captured");
        let id = app.slash.commands.generation;
        assert_eq!(first.units(), 2, "a cold picker needs both catalogs");
        assert!(iced_runtime::task::into_stream(first).is_some());
        assert!(iced_runtime::task::into_stream(prepare(&mut app, false)).is_none());
        let result = Ok(json!({"commands": {}, "plugin_commands": {}}));
        let wrong = Scope { route: Some("different".into()), ..profile.clone() };
        drop(update(&mut app, Action::CatalogLoaded(wrong, id, result.clone())));
        assert!(app.slash.commands.phase == Phase::Loading, "a mismatched route is ignored");
        drop(update(&mut app, Action::CatalogLoaded(profile.clone(), id.wrapping_add(1), result.clone())));
        assert!(app.slash.commands.phase == Phase::Loading, "a mismatched generation is ignored");
        drop(update(&mut app, Action::CatalogLoaded(profile, id, result)));
        assert!(matches!(app.slash.commands.phase, Phase::Ready(_)));
        assert!(iced_runtime::task::into_stream(prepare(&mut app, true)).is_none());
        assert_eq!(app.slash.commands.generation, id);
    });
}

#[test]
fn skill_candidate_loads_are_deduplicated_and_profile_bound() {
    let mut state = State::default();
    let first_scope = Scope { root: "profile-a".into(), route: Some("local".into()) };
    state.bind(&first_scope);
    let first = state.candidates.begin(Request::Lazy).unwrap();
    assert!(state.candidates.begin(Request::Lazy).is_none());
    assert!(matches!(state.candidates.finish(first, true), Some(Phase::Ready(_))));
    assert!(state.candidates.begin(Request::Reopen).is_none());
    state.bind(&Scope { root: "profile-b".into(), ..first_scope });
    let second = state.candidates.begin(Request::Lazy).unwrap();
    assert!(state.candidates.finish(first, true).is_none());
    assert!(matches!(state.candidates.finish(second, true), Some(Phase::Ready(_))));
    let refresh = state.candidates.begin(Request::Refresh).unwrap();
    assert!(state.candidates.begin(Request::Refresh).is_none());
    assert!(state.candidates.begin(Request::Refresh).is_none());
    assert!(matches!(state.candidates.finish(refresh, true), Some(Phase::Cold)));
    let replacement = state.candidates.begin(Request::Lazy).unwrap();
    state.chat_changed();
    assert!(state.candidates.finish(replacement, true).is_none());
    assert!(state.candidates.begin(Request::Lazy).is_some());
}

#[test]
fn failed_skill_reads_retry_on_reopen_but_empty_success_is_reusable() {
    crate::interaction_tests::isolated_ui_test(|| {
        let (mut app, _boot) = Mercury::new();
        fixture_chat(&mut app);
        drop(prepare(&mut app, false));
        let scope = app.slash.scope.clone().unwrap();
        let first = app.slash.candidates.generation;
        drop(update(&mut app, Action::SkillsLoaded(scope.clone(), first, Err("unavailable".into()))));
        assert!(app.slash.candidates.phase == Phase::Failed);
        assert!(iced_runtime::task::into_stream(prepare(&mut app, false)).is_none());
        let retry = prepare(&mut app, true);
        assert_eq!(retry.units(), 1, "retry only the failed skill lookup");
        assert!(iced_runtime::task::into_stream(retry).is_some());
        let second = app.slash.candidates.generation;
        assert_ne!(first, second);
        drop(update(&mut app, Action::SkillsLoaded(scope.clone(), first, Ok(vec!["stale/entry".into()]))));
        assert!(app.slash.skills.is_empty());
        drop(update(&mut app, Action::SkillsLoaded(scope, second, Ok(vec![]))));
        assert!(matches!(app.slash.candidates.phase, Phase::Ready(_)));
        assert!(iced_runtime::task::into_stream(prepare(&mut app, true)).is_none());
    });
}

fn fixture_chat(app: &mut Mercury) {
    let summary = app.library.as_ref().unwrap().create_session(None, None).unwrap();
    app.config = Config { base_url: "http://127.0.0.1:1/v1".into(), model: "fixture".into(), ..Default::default() };
    app.open_gateway_chat(summary);
    app.chat.ready = true;
    app.slash.invalidate();
}

#[test]
fn deferred_quick_entry_keeps_both_loads_and_reuses_the_empty_catalog() {
    crate::interaction_tests::isolated_ui_test(|| {
        tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap().block_on(async {
            let (url, mut seen, server) = fixture_gateway().await;
            let (mut app, _boot) = Mercury::new();
            let root = app.library.as_ref().unwrap().root().to_owned();
            crate::connections::save_test_token(&root, &url, "fixture-token").unwrap();
            app.connections.config.mode = crate::connections::Mode::Remote;
            app.connections.config.url = url;
            let route = remote::Route::selected(&root, &app.connections).unwrap();
            let summary = remote::remote_summary(&root, &route.view_key().unwrap(), &json!({"id":"quick-chat"})).unwrap();
            app.open_gateway_chat(summary);
            let connection = app.chat.connection().unwrap();
            app.slash.invalidate();
            app.chat.ready = false;
            app.composer = text_editor::Content::with_text("different draft");
            let draft = app.composer.text();
            drop(app.quick_chat("/version".into(), false));
            let task = app.gateway_update(remote::Update::snapshot(json!({"messages":[],"info":{},"running":false})));
            assert!(app.banner.as_ref().is_some_and(|note| note.text.starts_with("Mercury ")), "the queued command ran");
            assert_eq!(app.composer.text(), draft);
            assert!(iced_runtime::task::into_stream(prepare(&mut app, true)).is_none(), "dedup while both loads are pending");
            let mut stream = iced_runtime::task::into_stream(task).expect("snapshot returned the catalog tasks");
            let mut replies = (0, 0);
            tokio::time::timeout(Duration::from_secs(10), async {
                while let Some(event) = stream.next().await {
                    if let iced_runtime::Action::Output(Message::Slash(action)) = event {
                        match &action {
                            Action::CatalogLoaded(_, _, Ok(_)) => replies.0 += 1,
                            Action::SkillsLoaded(_, _, Ok(_)) => replies.1 += 1,
                            _ => panic!("unexpected slash response"),
                        }
                        assert!(iced_runtime::task::into_stream(update(&mut app, action)).is_none());
                    }
                }
            }).await.expect("snapshot tasks did not complete");
            assert_eq!(replies, (1, 1));
            assert!(app.slash.catalog.is_empty());
            assert!(iced_runtime::task::into_stream(prepare(&mut app, true)).is_none(), "reopening reuses both loads");
            let mut calls = 0;
            while let Ok(request) = seen.try_recv() {
                if request["method"] == "commands.catalog" { calls += 1; }
            }
            assert_eq!(calls, 1);
            connection.close();
            server.abort();
        });
    });
}

async fn resolve(app: &mut Mercury, command: &str) -> Task<Message> {
    let task = run_with_origin(app, command, true).unwrap();
    let mut stream = iced_runtime::task::into_stream(task).expect("skill worker");
    let event = tokio::time::timeout(Duration::from_secs(10), stream.next()).await.unwrap();
    let Some(iced_runtime::Action::Output(Message::Slash(action @ Action::SkillDispatchFinished(..)))) = event else {
        panic!("worker returned no skill resolution");
    };
    update(app, action)
}

#[test]
fn worker_checks_current_eligibility_even_when_an_old_suggestion_remains() {
    crate::interaction_tests::isolated_ui_test(|| {
        tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap().block_on(async {
            let (mut app, _boot) = Mercury::new();
            fixture_chat(&mut app);
            let root = app.library.as_ref().unwrap().root().to_owned();
            let id = "example/procedure".to_owned();
            mercury_engine::skill_catalog::put_documents(&root, "example/", vec![(id.clone(), SKILL.into())]).unwrap();
            app.slash.skills = skill_items([id.clone()]);
            let command = "/procedure preserve punctuation!  ";
            app.composer = text_editor::Content::with_text(command);
            let before = app.composer.text();
            mercury_engine::skill_catalog::enable(&root, &id, false).unwrap();
            drop(resolve(&mut app, command).await);
            assert!(!app.chat.submitting);
            assert!(app.banner.take().is_some_and(|banner| banner.error));
            assert_eq!(app.composer.text(), before);
            mercury_engine::skill_catalog::enable(&root, &id, true).unwrap();
            drop(resolve(&mut app, command).await);
            assert!(app.chat.submitting);
            assert_eq!(app.composer.text(), before, "do not replace the command with the wire prompt");
            let (submission, params) = app.chat.pending_submission_for_test().unwrap();
            assert_eq!(params["text"],
                "Use the \"procedure\" skill (call skill_view with name \"catalog:example/procedure\" first), then: preserve punctuation!");
            let submission = submission.to_owned();
            drop(app.gateway_update(remote::Update::Submitted(app.chat.submission_generation_for_test(), submission, Ok(json!({})))));
            assert!(app.composer.text().is_empty());
        });
    });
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

        drop(crate::capabilities::update(&mut app, crate::capabilities::Action::Enable(id.clone(), false)));
        let status = mercury_engine::skill_catalog::status(&root).unwrap();
        assert!(status.disabled.contains(&id));
        assert!(!app.slash.skills.iter().any(|item| item.name == "/procedure"));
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

        let root = app.library.as_ref().unwrap().root();
        let url = "http://127.0.0.1:1";
        crate::connections::save_test_token(root, url, "fixture-token").unwrap();
        app.connections.config.mode = crate::connections::Mode::Remote;
        app.connections.config.url = url.into();
        assert!(remote::Route::selected(root, &app.connections).is_ok());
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
        let command = "  /not-installed keep this text   ";
        app.composer = text_editor::Content::with_text(command);
        let draft = app.composer.text();
        let task = run_with_origin(&mut app, command, true).expect("slash input is handled");
        let request_id = app.slash.pending_dispatch.as_ref().expect("lookup is tracked").request_id;
        drop(task);

        let _ = update(&mut app, Action::SkillDispatchFinished(request_id, None));
        assert_eq!(app.composer.text(), draft);
        assert!(app.banner.as_ref().is_some_and(|banner| banner.error));
    });
}

#[test]
fn the_skill_limit_applies_to_matches_not_the_whole_catalog() {
    crate::interaction_tests::isolated_ui_test(|| {
        let (mut app, _boot) = Mercury::new();
        let mut ids: Vec<_> = (0..25).map(|n| format!("example/alpha{n:02}")).collect();
        ids.push("example/zzneedle".into());
        app.slash.skills = skill_items(ids);
        app.composer = text_editor::Content::with_text("/");
        let rows: Vec<_> = items(&app).into_iter().filter(|row| row.group == "Skills").collect();
        assert_eq!(rows.len(), 20);
        assert_eq!(rows[19].name, "/alpha19");
        app.composer = text_editor::Content::with_text("/NEEDLE");
        let rows: Vec<_> = items(&app).into_iter().filter(|row| row.group == "Skills").collect();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].name, "/zzneedle");
    });
}

fn pending_command(app: &mut Mercury) -> u64 {
    app.composer = text_editor::Content::with_text("  /procedure keep this draft  ");
    app.banner = None;
    drop(app.send());
    app.slash.pending_dispatch.as_ref().expect("dynamic lookup started").request_id
}

fn reject_late_result(app: &mut Mercury, request_id: u64) {
    let before = app.composer.text();
    let submitting = app.chat.submitting;
    let task = update(app, Action::SkillDispatchFinished(request_id, Some("example/procedure".into())));
    assert!(iced_runtime::task::into_stream(task).is_none());
    assert_eq!(app.composer.text(), before);
    assert_eq!(app.chat.submitting, submitting);
}

fn resolve_pending_command(app: &mut Mercury, id: u64) -> Task<Message> {
    update(app, Action::SkillDispatchFinished(id, Some("example/procedure".into())))
}

#[test]
fn refused_skill_handoffs_leave_the_exact_draft_in_place() {
    crate::interaction_tests::isolated_ui_test(|| {
        let (mut app, _boot) = Mercury::new();
        fixture_chat(&mut app);
        let refuse = |app: &mut Mercury| {
            let id = pending_command(app);
            let before = app.composer.text();
            let sending = app.chat.submitting;
            let task = resolve_pending_command(app, id);
            assert_eq!(task.units(), 0);
            assert_eq!(app.composer.text(), before);
            assert_eq!(app.chat.submitting, sending);
            assert!(app.chat.pending_submission_for_test().is_none());
        };
        app.chat.ready = false;
        refuse(&mut app);
        app.chat.ready = true;
        app.chat.held.applying = true;
        refuse(&mut app);
        app.chat.held.applying = false;
        app.running = true;
        app.chat.held.local = true;
        refuse(&mut app);
        app.running = false;
        app.chat.held.local = false;
        app.chat.submitting = true;
        refuse(&mut app);
        app.chat.submitting = false;
        app.config = app.portal_config();
        app.portal_connected = false;
        app.free_tier.status = None;
        assert!(crate::starter::sign_up_required(&app));
        refuse(&mut app);
        assert!(app.starter.held.is_none(), "an expanded skill must not be replayed after sign-in");
    });
}

#[test]
fn rejected_skill_keeps_text_files_and_retry_id_until_matching_acceptance() {
    crate::interaction_tests::isolated_ui_test(|| {
        let (mut app, _boot) = Mercury::new();
        fixture_chat(&mut app);
        let dir = app.current.as_ref().unwrap().directory.clone();
        let file = mercury_engine::Attachment::capture_bytes(&dir, "notes.txt".into(), b"notes").unwrap();
        app.draft_files.replace(&dir, vec![file.clone()]).unwrap();
        let id = pending_command(&mut app);
        let draft = app.composer.text();
        app.save_draft().unwrap();
        drop(resolve_pending_command(&mut app, id));
        let (submission, params) = app.chat.pending_submission_for_test().unwrap();
        assert_eq!(params["attachments"], json!([file.clone()]));
        assert_eq!(params["text"], "Use the \"procedure\" skill (call skill_view with name \"catalog:example/procedure\" first), then: keep this draft");
        let submission = submission.to_owned();
        assert_eq!(app.composer.text(), draft);
        drop(app.gateway_update(remote::Update::Submitted(app.chat.submission_generation_for_test(), submission.clone(), Err("fixture rejection".into()))));
        assert!(!app.chat.submitting);
        assert_eq!(app.composer.text(), draft);
        assert_eq!(app.draft_files.files, vec![file.clone()]);
        assert_eq!(std::fs::read_to_string(dir.join("draft.txt")).unwrap(), draft);
        assert_eq!(crate::attachments::DraftFiles::load(&dir).unwrap().files, vec![file.clone()]);

        drop(app.send());
        let retry = app.slash.pending_dispatch.as_ref().unwrap().request_id;
        drop(resolve_pending_command(&mut app, retry));
        assert_eq!(app.chat.pending_submission_for_test().unwrap().0, submission.as_str());
        drop(app.gateway_update(remote::Update::Submitted(app.chat.submission_generation_for_test() + 1, "other".into(), Ok(json!({})))));
        assert!(app.chat.submitting, "a stale receipt must not settle this send");
        assert_eq!(app.composer.text(), draft);
        assert_eq!(app.draft_files.files, vec![file]);
        drop(app.gateway_update(remote::Update::Submitted(app.chat.submission_generation_for_test(), submission, Ok(json!({})))));
        assert!(!app.chat.submitting);
        assert!(app.composer.text().is_empty());
        assert!(app.draft_files.files.is_empty());
        assert!(!dir.join("draft.txt").exists());
        assert!(crate::attachments::DraftFiles::load(&dir).unwrap().files.is_empty());
    });
}

#[test]
fn skill_receipts_do_not_consume_newer_edits_or_restored_text() {
    crate::interaction_tests::isolated_ui_test(|| {
        let (mut app, _boot) = Mercury::new();
        fixture_chat(&mut app);
        for restore in [false, true] {
            let id = pending_command(&mut app);
            let original = app.composer.text();
            drop(resolve_pending_command(&mut app, id));
            let submission = app.chat.pending_submission_for_test().unwrap().0.to_owned();
            drop(app.update_inner(Message::Edit(text_editor::Action::Edit(text_editor::Edit::Insert('x')))));
            assert_ne!(app.composer.text(), original);
            if restore { app.composer = text_editor::Content::with_text(&original); }
            let newer = app.composer.text();
            drop(app.gateway_update(remote::Update::Submitted(app.chat.submission_generation_for_test(), submission, Ok(json!({})))));
            assert_eq!(app.composer.text(), newer);
            assert!(app.chat.pending_submission_for_test().is_none());
        }
    });
}

#[test]
fn composer_paste_retires_the_lookup_before_the_clipboard_read_runs() {
    crate::interaction_tests::isolated_ui_test(|| {
        let (mut app, _boot) = Mercury::new();
        fixture_chat(&mut app);
        app.screen = Screen::Chat;
        let window = iced::window::Id::unique();
        app.webview.window = Some(window);
        let id = pending_command(&mut app);
        drop(app.update_inner(Message::PasteImageCheck(iced::window::Id::unique())));
        assert_eq!(app.slash.pending_dispatch.as_ref().unwrap().request_id, id);
        // Inspect the returned work without polling it: this test must not read the real clipboard.
        let paste = app.update_inner(Message::PasteImageCheck(window));
        assert!(paste.units() > 0);
        assert!(app.slash.pending_dispatch.is_none());
        reject_late_result(&mut app, id);
        let id = pending_command(&mut app);
        let menu = app.update_inner(Message::ComposerPaste);
        assert!(menu.units() > 0);
        assert!(app.slash.pending_dispatch.is_none());
        reject_late_result(&mut app, id);

        let id = pending_command(&mut app);
        let original = app.composer.text();
        drop(resolve_pending_command(&mut app, id));
        let submission = app.chat.pending_submission_for_test().unwrap().0.to_owned();
        let newer_paste = app.update_inner(Message::PasteImageCheck(window));
        assert!(newer_paste.units() > 0);
        drop(app.gateway_update(remote::Update::Submitted(app.chat.submission_generation_for_test(), submission, Ok(json!({})))));
        assert_eq!(app.composer.text(), original, "the paste still owns its draft");
    });
}

#[test]
fn whitespace_reverted_edits_attachments_and_reopened_chats_retire_dispatch() {
    crate::interaction_tests::isolated_ui_test(|| {
        let (mut app, _boot) = Mercury::new();
        let summary = app.library.as_ref().unwrap().create_session(None, None).unwrap();
        app.open_gateway_chat(summary.clone());
        app.chat.ready = true;
        let id = pending_command(&mut app);
        app.composer = text_editor::Content::with_text("/procedure keep this draft ");
        reject_late_result(&mut app, id);

        let id = pending_command(&mut app);
        let original = app.composer.text();
        app.composer.perform(text_editor::Action::Move(text_editor::Motion::DocumentEnd));
        drop(app.update_inner(Message::Edit(text_editor::Action::Edit(text_editor::Edit::Insert('x')))));
        assert_ne!(app.composer.text(), original);
        app.composer = text_editor::Content::with_text(&original);
        assert_eq!(app.composer.text(), original);
        reject_late_result(&mut app, id);

        let id = pending_command(&mut app);
        let file = mercury_engine::Attachment::capture_bytes(&summary.directory, "notes.txt".into(), b"new").unwrap();
        app.draft_files.files.push(file.clone());
        reject_late_result(&mut app, id);
        assert_eq!(app.draft_files.files, vec![file]);
        let id = pending_command(&mut app);
        app.draft_files.pending += 1;
        reject_late_result(&mut app, id);
        app.draft_files.pending = 0;
        let id = pending_command(&mut app);
        app.advance_draft_epoch();
        reject_late_result(&mut app, id);
        let id = pending_command(&mut app);
        app.run_id = app.run_id.wrapping_add(1);
        reject_late_result(&mut app, id);
        let id = pending_command(&mut app);
        app.chat.set_session_id_for_test(Some("different-session".into()));
        reject_late_result(&mut app, id);
    });
}

#[test]
fn new_dispatch_queue_and_resend_supersede_the_previous_lookup() {
    crate::interaction_tests::isolated_ui_test(|| {
        let (mut app, _boot) = Mercury::new();
        let summary = app.library.as_ref().unwrap().create_session(None, None).unwrap();
        app.open_gateway_chat(summary);
        app.chat.ready = true;
        let first = pending_command(&mut app);
        let second = pending_command(&mut app);
        assert_ne!(first, second);
        reject_late_result(&mut app, first);
        assert_eq!(app.slash.pending_dispatch.as_ref().unwrap().request_id, second);
        app.running = true;
        drop(app.update_inner(Message::Submit(crate::chat_view::Delivery::Queue)));
        assert!(app.chat.submitting);
        assert!(app.slash.pending_dispatch.is_none());
        reject_late_result(&mut app, second);

        app.running = false;
        app.chat.submitting = false;
        app.history.turns.push(mercury_engine::Turn { guards: Default::default(),
            prompt: "earlier prompt".into(), model: String::new(), context: String::new(),
            attachments: vec![], entries: vec![], message_times: vec![], status: mercury_engine::Status::Complete,
        });
        let id = pending_command(&mut app);
        drop(app.resend_turn(0));
        assert!(app.chat.submitting);
        assert!(app.slash.pending_dispatch.is_none());
        reject_late_result(&mut app, id);
    });
}

#[test]
fn plugin_mutation_reloads_skills_even_without_a_gateway() {
    crate::interaction_tests::isolated_ui_test(|| {
        let (mut app, _boot) = Mercury::new();
        let id = pending_command(&mut app);
        app.slash.skills = skill_items(["plugin/fixture/procedure".to_owned()]);
        app.connections.config.mode = crate::connections::Mode::Remote;
        app.connections.config.url.clear();
        let task = crate::capabilities::update(&mut app,
            crate::capabilities::Action::PluginInstalled("fixture".into(), Ok("updated".into())));
        assert!(app.slash.pending_dispatch.is_none());
        assert!(app.slash.skills.is_empty());
        assert_eq!(task.units(), 1, "only the skill lookup can run without a gateway");
        assert!(iced_runtime::task::into_stream(task).is_some(), "skill reload is independent of the RPC");
        reject_late_result(&mut app, id);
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
