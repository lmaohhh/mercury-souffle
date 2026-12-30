use super::*;
use crate::interaction_tests::isolated_ui_test;
use iced::futures::StreamExt;

async fn settle_search(app: &mut Mercury, task: iced::Task<Message>) {
    let mut pending = vec![task];
    while let Some(task) = pending.pop() {
        let Some(mut stream) = iced_runtime::task::into_stream(task) else {
            continue;
        };
        while let Some(action) = stream.next().await {
            if let iced_runtime::Action::Output(message) = action {
                pending.push(app.update(message));
            }
        }
    }
}

fn saved(lib: &Library, project: Option<&str>, title: &str) -> SessionSummary {
    let row = lib.create_session(project, Some(title)).unwrap();
    Session::open(&row.directory)
        .unwrap()
        .record_turn(mercury_engine::Turn { guards: Default::default(),
            prompt: title.into(),
            context: String::new(),
            attachments: vec![],
            message_times: vec![],
            model: "fixture".into(),
            entries: vec![],
            status: mercury_engine::Status::Complete,
        })
        .unwrap();
    lib.touch_session(&row.id).unwrap()
}

#[test]
fn startup_restores_valid_tabs_and_explicit_windows_override_reopen_preferences() {
    isolated_ui_test(|| {
        let lib = Library::open_default().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let project = lib.add_project(workspace.path()).unwrap();
        let old = saved(&lib, None, "Archived");
        lib.set_archived(&old.id, true).unwrap();
        let first = saved(&lib, Some(&project.id), "Saved tab");
        let second = saved(&lib, Some(&project.id), "Last active");
        let mut tabs = tabs::State::default();
        tabs.activate(&old, false);
        tabs.activate(&first, false);
        tabs.save(lib.root()).unwrap();
        lib.select_session(&second.id).unwrap();

        let (mut app, _) = Mercury::new();
        assert_eq!(app.onboarding.kind, onboarding::Kind::Rename);
        assert_eq!(app.project, Some(project.clone()));
        assert_eq!(app.projects, [project]);
        assert_eq!(app.current.as_ref().unwrap().id, first.id);
        assert_eq!(app.tabs.entries.len(), 1);
        assert_eq!(app.sessions.len(), 2);
        assert!(app.sessions.iter().all(|s| !s.archived));
        app.appearance.preferences.reopen_last_chat = false;
        assert!(app.startup_catalog(None).is_none());
        assert_eq!(app.startup_catalog(Some(&second.id)).unwrap().id, second.id);
        app.appearance.preferences.reopen_last_chat = true;
        lib.select_session(&second.id).unwrap();
        assert_eq!(app.startup_catalog(Some("missing")).unwrap().id, first.id);
        tabs::State::default().save(lib.root()).unwrap();
        assert_eq!(app.startup_catalog(None).unwrap().id, second.id);
        assert!(app.tabs.entries.is_empty());
    });
}

#[test]
fn archive_hints_follow_the_project_while_command_center_keeps_all_chats() {
    isolated_ui_test(|| {
        let lib = Library::open_default().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let project = lib.add_project(workspace.path()).unwrap();
        let elsewhere = saved(&lib, None, "General");
        let archived = saved(&lib, Some(&project.id), "Project");
        lib.set_archived(&archived.id, true).unwrap();
        lib.select_project(Some(&project.id)).unwrap();
        let (mut app, _) = Mercury::new();
        assert_eq!(app.project.as_ref().unwrap().id, project.id);
        app.screen = Screen::CommandCenter;
        app.refresh_sessions();
        assert!(app.has_archived_sessions && app.sessions.is_empty());
        for id in [&archived.id, &elsewhere.id] {
            assert!(app.command_sessions.iter().any(|s| &s.id == id));
        }
        let _ = app.update(Message::ArchiveFilter(ArchiveFilter::Archived));
        assert!(!app.has_archived_sessions);
        assert_eq!(app.sessions, [lib.session(&archived.id).unwrap()]);
        lib.set_archived(&archived.id, false).unwrap();
        let _ = app.update(Message::ArchiveFilter(ArchiveFilter::Active));
        assert!(!app.has_archived_sessions);
        assert_eq!(app.sessions, [lib.session(&archived.id).unwrap()]);
    });
}

#[test]
fn closed_archived_tabs_and_empty_project_hints_survive_startup() {
    isolated_ui_test(|| {
        let lib = Library::open_default().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let project = lib.add_project(workspace.path()).unwrap();
        let old = saved(&lib, None, "Archived elsewhere");
        let mut tabs = tabs::State::default();
        tabs.activate(&old, false);
        tabs.close(&old.id);
        tabs.save(lib.root()).unwrap();
        lib.set_archived(&old.id, true).unwrap();
        lib.select_project(Some(&project.id)).unwrap();

        let (mut app, _) = Mercury::new();
        app.refresh_sessions();
        assert!(app.sessions.is_empty());
        assert!(
            !app.has_archived_sessions,
            "another project's archive leaked into the hint"
        );
        let snapshot = lib.catalog_snapshot().unwrap();
        assert!(!app.has_archived(&snapshot));
        let mut restored = tabs::State::load(&snapshot);
        assert!(restored.entries.is_empty() && restored.active.is_none());
        assert_eq!(restored.reopen().as_deref(), Some(old.id.as_str()));
        assert!(restored.reopen().is_none());
    });
}

#[test]
fn archive_hint_and_command_center_follow_the_live_gateway_selection() {
    isolated_ui_test(|| {
        let lib = Library::open_default().unwrap();
        let old = saved(&lib, None, "Old notes");
        lib.set_archived(&old.id, true).unwrap();
        let active = saved(&lib, None, "Current");
        let (mut app, _) = Mercury::new();
        app.refresh_sessions();
        assert_eq!(app.archive_filter, ArchiveFilter::Active);
        assert!(app.sessions.iter().any(|s| s.id == active.id));
        assert!(!app.needs_archive_hint());
        assert!(!app.has_archived_sessions);
        app.archive_filter = ArchiveFilter::Archived;
        app.sessions.clear();
        assert!(!app.needs_archive_hint());
        app.archive_filter = ArchiveFilter::Active;
        assert!(app.needs_archive_hint());
        app.command_sessions.clear();
        app.command_error = Some("old error".into());
        app.refresh_command_center();
        assert!(app.command_error.is_none());
        assert!(app.command_sessions.iter().any(|s| s.id == old.id));
        assert!(app.command_sessions.iter().any(|s| s.id == active.id));
        let origin = "http://127.0.0.1:1";
        connections::save_test_token(lib.root(), origin, "fixture").unwrap();
        app.connections.config.url = origin.into();
        app.connections.config.mode = connections::Mode::Remote;
        app.refresh_gateway_route();
        app.chat.tasks.clear();
        assert!(app.chat.is_remote());
        assert!(!app.needs_archive_hint());
        app.refresh_command_center();
        assert!(app.command_sessions.is_empty() && app.command_error.is_none());
        app.connections.config.mode = connections::Mode::Local;
        app.refresh_gateway_route();
        assert!(!app.chat.is_remote());
        assert_eq!(app.current.as_ref().unwrap().id, active.id);
        assert!(app.sessions.iter().any(|s| s.id == active.id));
        app.chat.tasks.clear();
    });
}

#[test]
fn empty_drafts_do_not_skip_the_welcome_screen_or_advertise_an_archive() {
    isolated_ui_test(|| {
        let library = Library::open_default().unwrap();
        let draft = library.create_session(None, Some("Unsent")).unwrap();
        assert!(draft.last_active.is_none());
        let catalog = library.catalog_snapshot().unwrap();
        assert!(catalog.has_sessions(&SessionQuery::default()).unwrap());
        let (mut app, _) = Mercury::new();
        assert_eq!(app.onboarding.kind, onboarding::Kind::Welcome);
        assert!(app.sessions.is_empty());
        library.set_archived(&draft.id, true).unwrap();
        let catalog = library.catalog_snapshot().unwrap();
        assert!(
            catalog
                .has_sessions(&SessionQuery {
                    archive: ArchiveFilter::Archived,
                    ..Default::default()
                })
                .unwrap()
        );
        assert!(!app.has_archived(&catalog));
        app.refresh_sessions();
        assert!(!app.has_archived_sessions);
        let saved = saved(&library, None, "Visible");
        library.set_archived(&saved.id, true).unwrap();
        app.refresh_sessions();
        assert!(app.has_archived_sessions);
    });
}

#[test]
fn refreshing_only_the_hint_tracks_archive_changes_and_clears_stale_results() {
    isolated_ui_test(|| {
        let library = Library::open_default().unwrap();
        let (mut app, _) = Mercury::new();
        app.has_archived_sessions = true;
        app.refresh_archived_availability();
        assert!(!app.has_archived_sessions);

        let chat = saved(&library, None, "From another window");
        library.set_archived(&chat.id, true).unwrap();
        app.refresh_archived_availability();
        assert!(app.has_archived_sessions);

        app.archive_filter = ArchiveFilter::Archived;
        app.refresh_archived_availability();
        assert!(!app.has_archived_sessions);
        app.archive_filter = ArchiveFilter::Active;
        app.refresh_archived_availability();
        assert!(app.has_archived_sessions);

        library.set_archived(&chat.id, false).unwrap();
        app.refresh_archived_availability();
        assert!(!app.has_archived_sessions);
        assert!(app.sessions.is_empty());
    });
}

#[test]
fn remote_startup_never_opens_a_same_id_local_window() {
    isolated_ui_test(|| {
        let library = Library::open_default().unwrap();
        let chat = saved(&library, None, "Local only");
        let (mut app, _) = Mercury::new();
        app.connections.config.mode = connections::Mode::Remote;
        app.appearance.preferences.reopen_last_chat = true;
        app.tabs = tabs::State::default();
        app.sessions.clear();
        assert!(app.startup_catalog(Some(&chat.id)).is_none());
        assert!(app.tabs.entries.is_empty() && app.sessions.is_empty());
    });
}

#[tokio::test]
async fn local_search_coalesces_bursts_and_preserves_order_hints_and_clear() {
    if !crate::interaction_tests::in_isolated_profile() {
        return;
    }
    let library = Library::open_default().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let project = library.add_project(workspace.path()).unwrap();
    library.select_project(Some(&project.id)).unwrap();
    let missing = saved(&library, Some(&project.id), "Missing directory");
    let small = saved(&library, Some(&project.id), "Small record");
    let large: Vec<_> = (0..64)
        .map(|index| {
            saved(
                &library,
                Some(&project.id),
                &format!("Large catalog {index}"),
            )
        })
        .collect();
    let archived = saved(&library, Some(&project.id), "Archived marker");
    library.set_archived(&archived.id, true).unwrap();
    let small = library.set_pinned(&small.id, true).unwrap();
    library.set_pinned(&large[1].id, true).unwrap();
    library.move_pinned(&large[1].id, Some(&small.id)).unwrap();

    let (mut app, _) = Mercury::new();
    app.chat.tasks.clear();
    std::fs::remove_dir_all(&missing.directory).unwrap();
    let edits = (0..80).map(|index| {
        let query = if index == 79 {
            "Large catalog 63 ".to_owned()
        } else {
            format!("Large catalog {index}")
        };
        app.update(Message::Search(query))
    });
    let burst = iced::Task::batch(edits);
    settle_search(&mut app, burst).await;
    assert_eq!(
        app.local_search
            .scans
            .load(std::sync::atomic::Ordering::Relaxed),
        2,
        "a burst runs the in-flight query and only its newest pending replacement"
    );
    assert_eq!(
        app.sessions
            .iter()
            .map(|row| row.id.as_str())
            .collect::<Vec<_>>(),
        [large[63].id.as_str()]
    );

    let task = app.update(Message::Search("Small record".into()));
    settle_search(&mut app, task).await;
    assert_eq!(app.sessions, [small.clone()]);
    assert!(app.sessions[0].pinned);
    assert_eq!(
        app.local_search
            .scans
            .load(std::sync::atomic::Ordering::Relaxed),
        3
    );

    let task = app.update(Message::Search("Archived marker".into()));
    settle_search(&mut app, task).await;
    assert!(app.sessions.is_empty());
    assert!(
        app.has_archived_sessions,
        "an active-filter miss still advertises matching archived chats"
    );
    assert_eq!(
        app.local_search
            .scans
            .load(std::sync::atomic::Ordering::Relaxed),
        4
    );

    let task = app.update(Message::Search(String::new()));
    settle_search(&mut app, task).await;
    assert_eq!(
        app.sessions.len(),
        65,
        "clearing returns all valid, active, non-empty project rows"
    );
    assert!(!app.sessions.iter().any(|row| row.id == missing.id));
    let pins: Vec<_> = app
        .sessions
        .iter()
        .filter(|row| row.pinned)
        .map(|row| row.id.as_str())
        .collect();
    assert_eq!(pins, [large[1].id.as_str(), small.id.as_str()]);
    assert!(
        !app.has_archived_sessions,
        "visible active rows suppress the archive-only hint"
    );
    assert_eq!(
        app.local_search
            .scans
            .load(std::sync::atomic::Ordering::Relaxed),
        5
    );
}

#[tokio::test]
async fn local_search_rechecks_concurrent_rename_and_archive_before_publishing() {
    if !crate::interaction_tests::in_isolated_profile() {
        return;
    }
    let library = Library::open_default().unwrap();
    let row = saved(&library, None, "Concurrent original");
    let (mut app, _) = Mercury::new();
    app.chat.tasks.clear();

    let mut pending =
        iced_runtime::task::into_stream(app.update(Message::Search("Concurrent".into())))
            .expect("local search starts a worker");
    let first_reply = match pending.next().await.unwrap() {
        iced_runtime::Action::Output(message) => message,
        _ => panic!("unexpected task action"),
    };
    library
        .rename_session(&row.id, "Concurrent renamed")
        .unwrap();
    let follow = app.update(first_reply);
    settle_search(&mut app, follow).await;
    assert_eq!(app.sessions[0].title, "Concurrent renamed");
    assert_eq!(
        app.local_search
            .scans
            .load(std::sync::atomic::Ordering::Relaxed),
        2
    );

    let mut pending =
        iced_runtime::task::into_stream(app.update(Message::Search("Concurrent ".into())))
            .expect("spaced edit starts a fresh worker");
    let second_reply = match pending.next().await.unwrap() {
        iced_runtime::Action::Output(message) => message,
        _ => panic!("unexpected task action"),
    };
    library.set_archived(&row.id, true).unwrap();
    let follow = app.update(second_reply);
    settle_search(&mut app, follow).await;
    assert!(app.sessions.is_empty());
    assert!(app.has_archived_sessions);
    assert_eq!(
        app.local_search
            .scans
            .load(std::sync::atomic::Ordering::Relaxed),
        4
    );
}

#[tokio::test]
async fn local_search_rejects_a_pending_profile_query_reply() {
    if !crate::interaction_tests::in_isolated_profile() {
        return;
    }
    let old_library = Library::open_default().unwrap();
    saved(&old_library, None, "Old profile marker");
    let (mut app, _) = Mercury::new();
    app.chat.tasks.clear();
    let mut pending =
        iced_runtime::task::into_stream(app.update(Message::Search("Old profile".into())))
            .expect("first query starts a worker");
    let old_reply = match pending.next().await.unwrap() {
        iced_runtime::Action::Output(message) => message,
        _ => panic!("unexpected task action"),
    };

    let replacement_root = tempfile::tempdir().unwrap();
    let replacement = Library::open(replacement_root.path()).unwrap();
    let current = saved(&replacement, None, "Replacement profile marker");
    app.library = Some(replacement);
    app.run_id = app.run_id.wrapping_add(1);
    app.screen = Screen::CommandCenter;
    let no_worker_yet = app.update(Message::Search("Replacement profile".into()));
    let next = app.update(old_reply);
    settle_search(&mut app, iced::Task::batch([no_worker_yet, next])).await;
    assert_eq!(app.sessions, [current.clone()]);
    assert_eq!(app.command_sessions, [current]);
    assert_eq!(
        app.local_search
            .scans
            .load(std::sync::atomic::Ordering::Relaxed),
        2
    );
}

#[test]
fn repeated_refreshes_share_one_catalog_parse_until_the_revision_moves() {
    isolated_ui_test(|| {
        let library = Library::open_default().unwrap();
        let row = saved(&library, None, "Shared read");
        let (mut app, _) = Mercury::new();
        assert!(app.sessions.iter().any(|s| s.id == row.id));
        let startup = app.catalog.loads.load(std::sync::atomic::Ordering::Relaxed);
        app.refresh_sessions();
        app.refresh_command_center();
        app.refresh_archived_availability();
        assert_eq!(
            app.catalog.loads.load(std::sync::atomic::Ordering::Relaxed),
            startup,
            "unchanged refreshes reuse the one cached snapshot"
        );
        // A change from another window is still picked up: the revision check sees it move.
        library.rename_session(&row.id, "Renamed elsewhere").unwrap();
        app.refresh_sessions();
        assert!(
            app.catalog.loads.load(std::sync::atomic::Ordering::Relaxed) > startup,
            "a moved revision re-reads the catalog"
        );
        assert!(app.sessions.iter().any(|s| s.title == "Renamed elsewhere"));
    });
}

#[test]
fn the_sync_tick_applies_another_window_s_write_off_the_ui_thread() {
    isolated_ui_test(|| {
        let library = Library::open_default().unwrap();
        let row = saved(&library, None, "Made here");
        let (mut app, _) = Mercury::new();
        let startup = app.catalog.loads.load(std::sync::atomic::Ordering::Relaxed);
        library.rename_session(&row.id, "Renamed elsewhere").unwrap();
        let _ = app.update(Message::SyncTick);
        assert!(
            app.sessions
                .iter()
                .any(|s| s.id == row.id && s.title == "Renamed elsewhere"),
            "the tick reloads the other window's write"
        );
        assert_eq!(
            app.catalog.loads.load(std::sync::atomic::Ordering::Relaxed),
            startup,
            "the tick's parse leaves the UI thread"
        );
        let _ = app.update(Message::SyncTick);
        assert_eq!(
            app.catalog.loads.load(std::sync::atomic::Ordering::Relaxed),
            startup,
            "an unchanged tick reads nothing new"
        );
    });
}

#[test]
fn the_sync_tick_skips_while_one_look_is_still_out() {
    isolated_ui_test(|| {
        let library = Library::open_default().unwrap();
        let row = saved(&library, None, "Present");
        let (mut app, _) = Mercury::new();
        let startup = app.catalog.loads.load(std::sync::atomic::Ordering::Relaxed);
        library.rename_session(&row.id, "Renamed elsewhere").unwrap();
        // A look is already out: this tick does not start another.
        app.catalog.reloading = true;
        let _ = app.update(Message::SyncTick);
        assert!(
            app.sessions.iter().all(|s| s.title != "Renamed elsewhere"),
            "the skipped tick applied nothing"
        );
        assert_eq!(
            app.catalog.loads.load(std::sync::atomic::Ordering::Relaxed),
            startup
        );
    });
}

#[test]
fn an_outdated_catalog_reply_is_dropped() {
    isolated_ui_test(|| {
        let library = Library::open_default().unwrap();
        let row = saved(&library, None, "Present");
        let (mut app, _) = Mercury::new();
        let known = app.catalog.revision;
        let _ = app.update(Message::SyncTick);
        library.rename_session(&row.id, "Renamed elsewhere").unwrap();
        app.sessions.clear();
        // A reply from an older look is dropped: only the newest look may land.
        let stale = CatalogLook {
            generation: 0,
            root: library.root().to_owned(),
            identity: library.identity().map(str::to_owned),
            known,
            first: false,
        };
        let found = read_catalog_look(&library, &stale);
        let _ = app.update(crate::Message::Import(crate::imports::Message::CatalogReloaded(stale, found)));
        assert!(
            app.sessions.is_empty(),
            "the outdated reply refreshed nothing"
        );
    });
}

#[test]
fn import_typing_reads_nothing_and_a_finished_copy_refreshes_once() {
    isolated_ui_test(|| {
        let library = Library::open_default().unwrap();
        let (mut app, _) = Mercury::new();
        let before = app.catalog.loads.load(std::sync::atomic::Ordering::Relaxed);
        let _ = app.update(Message::Import(imports::Message::PathChanged(
            "/history/state.db".into(),
        )));
        let _ = app.update(Message::Import(imports::Message::Search("match".into())));
        let _ = app.update(Message::Import(imports::Message::Loaded(Err(
            "fixture".into(),
        ))));
        let _ = app.update(Message::Import(imports::Message::Clear));
        assert_eq!(
            app.catalog.loads.load(std::sync::atomic::Ordering::Relaxed),
            before,
            "typing, filtering and clearing in the panel read no catalog"
        );
        // A finished copy, as the panel's worker would report one.
        let made = saved(&library, None, "Copied chat");
        let report = mercury_library::ImportReport {
            session: made,
            imported_messages: 1,
            archive_path: std::path::PathBuf::from("fixture-upstream.db"),
            already_imported: false,
            warnings: vec![],
        };
        let _ = app.update(Message::Import(imports::Message::Imported(Box::new(
            Ok(report),
        ))));
        assert!(app.sessions.iter().any(|s| s.title == "Copied chat"));
        assert_eq!(
            app.catalog.loads.load(std::sync::atomic::Ordering::Relaxed),
            before,
            "the finished copy's refresh reuses the off-thread look"
        );
    });
}

#[test]
fn the_sessions_settings_page_reads_the_archive_from_the_shared_snapshot() {
    isolated_ui_test(|| {
        let library = Library::open_default().unwrap();
        let archived = saved(&library, None, "Archived marker");
        library.set_archived(&archived.id, true).unwrap();
        let (mut app, _) = Mercury::new();
        let before = app.catalog.loads.load(std::sync::atomic::Ordering::Relaxed);
        app.settings_view = settings::View::Sessions;
        let _ = app.update(Message::ProfileSetting(profile_settings::Action::Maintain));
        assert!(
            app.profile_settings
                .archive
                .iter()
                .any(|s| s.id == archived.id),
            "the Sessions page lists the archive"
        );
        assert_eq!(
            app.catalog.loads.load(std::sync::atomic::Ordering::Relaxed),
            before,
            "the archive list reuses the cached snapshot"
        );
        // Another settings page never reads the archive.
        app.profile_settings.archive.clear();
        app.settings_view = settings::View::Chat;
        let _ = app.update(Message::ProfileSetting(profile_settings::Action::Maintain));
        assert!(
            app.profile_settings.archive.is_empty(),
            "another settings page lists no archive"
        );
    });
}

#[test]
fn opening_a_chat_reads_the_catalog_once_for_selection_and_hint() {
    isolated_ui_test(|| {
        let library = Library::open_default().unwrap();
        let archived = saved(&library, None, "Archived marker");
        library.set_archived(&archived.id, true).unwrap();
        let draft = library.create_session(None, Some("Unsent draft")).unwrap();
        let (mut app, _) = Mercury::new();
        // The visible list is empty, so the archive hint consults the catalog.
        assert!(app.sessions.is_empty());
        assert!(app.has_archived_sessions);
        let before = app.catalog.loads.load(std::sync::atomic::Ordering::Relaxed);
        app.open_chat(draft.clone());
        assert_eq!(app.current.as_ref().unwrap().id, draft.id);
        assert!(
            app.has_archived_sessions,
            "the open draft leaves the empty-list hint"
        );
        assert_eq!(
            app.catalog.loads.load(std::sync::atomic::Ordering::Relaxed),
            before,
            "the open's selection and hint reuse one snapshot"
        );
    });
}
