use super::*;
use crate::interaction_tests::isolated_ui_test;
use mercury_library::{Library, SessionSummary};

fn registered(app: &mut Mercury, folder: &Path, name: &str) -> Project {
    let library = app.library.as_ref().unwrap();
    let project = library.create_project(folder, Some(name), false).unwrap();
    app.projects = library.projects().unwrap();
    project
}

pub(crate) fn saved(library: &Library, project: &Project, title: &str) -> SessionSummary {
    let chat = library.create_session(Some(&project.id), Some(title)).unwrap();
    mercury_engine::Session::open(&chat.directory)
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
    library.touch_session(&chat.id).unwrap()
}

fn paste(ticket: u64, value: &str) -> Browse {
    let edit = text_editor::Edit::Paste(Arc::new(value.into()));
    Browse::Edit(ticket, text_editor::Action::Edit(edit))
}

#[test]
fn reading_index_and_detail_leave_the_workspace_chat_and_composer_alone() {
    isolated_ui_test(|| {
        let (mut app, _boot) = Mercury::new();
        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        let selected = registered(&mut app, a.path(), "Selected");
        let other = registered(&mut app, b.path(), "Other");
        let library = app.library.clone().unwrap();
        library.select_project(Some(&selected.id)).unwrap();
        app.project = Some(selected.clone());
        let current = app.current.clone();
        let saved_chat = library.active_session().unwrap();
        let sessions = library.sessions(None).unwrap();
        app.composer = text_editor::Content::with_text("unsent chat");
        let before = app.composer.text();

        let _ = browse(&mut app, Browse::Index);
        let _ = browse(&mut app, Browse::Detail(other.id.clone()));
        assert_eq!(app.screen, crate::Screen::Projects);
        assert_eq!(app.project_browser.detail.as_ref(), Some(&other));
        assert_eq!(app.project.as_ref(), Some(&selected));
        assert_eq!(library.selected_project().unwrap(), Some(selected));
        assert_eq!(library.active_session().unwrap(), saved_chat);
        assert_eq!(app.current, current);
        assert_eq!(app.composer.text(), before);
        assert_eq!(library.sessions(None).unwrap(), sessions);
    });
}

#[test]
fn reading_recents_use_the_requested_project_not_the_sidebar_or_pin_order() {
    let home = tempfile::tempdir().unwrap();
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    let library = Library::open(home.path()).unwrap();
    let selected = library.create_project(a.path(), Some("Selected"), true).unwrap();
    let other = library.create_project(b.path(), Some("Other"), false).unwrap();
    saved(&library, &selected, "wrong project");
    let hidden = saved(&library, &other, "hidden");
    library.set_hidden(&hidden.id, true).unwrap();
    let archived = saved(&library, &other, "archived");
    library.set_archived(&archived.id, true).unwrap();
    library.create_session(Some(&other.id), None).unwrap();
    let old = saved(&library, &other, "pinned");
    library.set_pinned(&old.id, true).unwrap();
    let new = saved(&library, &other, "latest");
    let catalog = library.catalog_snapshot().unwrap();
    let rows = recent_chats(&catalog, &other.id).unwrap();
    let ids: Vec<_> = rows.into_iter().map(|chat| chat.id).collect();
    assert_eq!(ids, [new.id, old.id]);
    assert!(recent_chats(&catalog, "not registered").is_none());
}

#[test]
fn reading_project_drafts_survive_navigation_and_clear_individually() {
    isolated_ui_test(|| {
        let (mut app, _boot) = Mercury::new();
        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        let first = registered(&mut app, a.path(), "One");
        let second = registered(&mut app, b.path(), "Two");
        let _ = browse(&mut app, Browse::Index);
        let _ = browse(&mut app, Browse::Detail(first.id.clone()));
        let old = app.project_browser.ticket;
        let edit = paste(old, "private first");
        assert!(!format!("{edit:?}").contains("private"));
        let _ = browse(&mut app, edit);
        let _ = browse(&mut app, Browse::Index);
        let _ = browse(&mut app, Browse::Detail(second.id.clone()));
        let _ = browse(&mut app, paste(old, "stale"));
        assert_eq!(app.project_browser.draft(&second.id), "");
        let ticket = app.project_browser.ticket;
        let _ = browse(&mut app, paste(ticket, "private second"));
        app.project_browser.leave();
        assert_eq!(app.project_browser.draft(&first.id), "private first");
        let _ = browse(&mut app, Browse::Index);
        let _ = browse(&mut app, Browse::Detail(first.id.clone()));
        assert_eq!(app.project_browser.draft(&first.id), "private first");
        assert_eq!(app.project_browser.draft(&second.id), "private second");
        app.project_browser.clear_draft(&first.id);
        assert_eq!(app.project_browser.draft(&first.id), "");
        let _ = browse(&mut app, Browse::Index);
        let _ = browse(&mut app, Browse::Detail(second.id.clone()));
        assert_eq!(app.project_browser.draft(&second.id), "private second");
        assert_eq!(app.project_browser.editor.as_ref().unwrap().text(), "private second");
    });
}

#[test]
fn reading_stale_or_busy_actions_never_start_a_chat_or_open_a_session() {
    isolated_ui_test(|| {
        let (mut app, _boot) = Mercury::new();
        crate::settings_surface_tests::settle_local_startup(&mut app);
        let folder = tempfile::tempdir().unwrap();
        let project = registered(&mut app, folder.path(), "Work");
        let library = app.library.clone().unwrap();
        let chat = saved(&library, &project, "Keep closed");
        let current = app.current.clone();
        let _ = browse(&mut app, Browse::Index);
        let _ = browse(&mut app, Browse::Detail(project.id.clone()));
        let ticket = app.project_browser.ticket;
        let rows = recent_chats(&library.catalog_snapshot().unwrap(), &project.id);
        let _ = browse(&mut app, Browse::Loaded(ticket, rows));
        let _ = browse(&mut app, paste(ticket, "keep this"));
        let revision = app.project_browser.revision;
        let send = Browse::Act(ticket, Intent::Send(revision));
        let open = Browse::Act(ticket, Intent::Open(chat.id));
        let blocked = |app: &mut Mercury, action| {
            let task = browse(app, action);
            assert!(iced_runtime::task::into_stream(task).is_none());
            assert!(app.project_browser.pending.is_none());
        };
        blocked(&mut app, Browse::Act(ticket, Intent::Blank));
        blocked(&mut app, Browse::Act(ticket, Intent::Open("unknown".into())));
        app.running = true;
        blocked(&mut app, send.clone());
        blocked(&mut app, open.clone());
        app.running = false;
        app.chat.submitting = true;
        blocked(&mut app, send.clone());
        blocked(&mut app, open.clone());
        app.chat.submitting = false;
        let _ = browse(&mut app, paste(ticket, "!"));
        blocked(&mut app, send);
        let _ = browse(&mut app, open.clone());
        assert!(app.project_browser.pending.is_some());
        let _ = browse(&mut app, Browse::Index);
        blocked(&mut app, open);
        assert_eq!(app.current, current);
        assert_eq!(app.project_browser.draft(&project.id), "keep this!");
    });
}

#[test]
fn reading_remote_and_switched_owners_refuse_local_actions_and_late_results() {
    isolated_ui_test(|| {
        let (mut app, _boot) = Mercury::new();
        let folder = tempfile::tempdir().unwrap();
        let project = registered(&mut app, folder.path(), "Private");
        let _ = browse(&mut app, Browse::Index);
        let _ = browse(&mut app, Browse::Detail(project.id.clone()));
        let ticket = app.project_browser.ticket;
        let _ = browse(&mut app, paste(ticket, "private draft"));
        let original = app.library.take();
        let other = tempfile::tempdir().unwrap();
        app.library = Some(Library::open(other.path()).unwrap());
        assert!(!app.project_browser.current(&app));
        let _ = browse(&mut app, Browse::Loaded(ticket, Some(vec![])));
        assert!(app.project_browser.recents.is_none());
        let _ = browse(&mut app, Browse::Index);
        assert_eq!(app.project_browser.draft(&project.id), "");
        app.library = original;
        app.connections.config.mode = crate::connections::Mode::Remote;
        app.chat.scopes_available = true;
        app.chat.remote_projects = vec![(project.id.clone(), "Remote".into())];
        let _ = browse(&mut app, Browse::Index);
        let remote_ticket = app.project_browser.ticket;
        let _ = browse(&mut app, Browse::Detail(project.id.clone()));
        let _ = browse(&mut app, Browse::Manage(remote_ticket));
        let _ = browse(&mut app, Browse::Scope(remote_ticket, Some("unknown".into())));
        let _ = browse(&mut app, Browse::Act(ticket, Intent::Blank));
        assert!(app.project_browser.detail.is_none());
        assert_eq!(app.project_browser.draft(&project.id), "");
        assert!(app.chat.scope.is_none());
        assert_eq!(app.screen, crate::Screen::Projects);
        assert!(app.library.as_ref().unwrap().selected_project().unwrap().is_none());
    });
}

#[test]
fn reading_project_search_matches_names_and_paths_but_not_archives() {
    let mut project = Project {
        id: "p".into(),
        name: "Bücher".into(),
        path: "Some/Other/Folder".into(),
        folders: vec![],
        archived: false,
    };
    assert!(matches_project(&project, "büch"));
    assert!(matches_project(&project, "other"));
    assert!(!matches_project(&project, "missing"));
    project.archived = true;
    assert!(!matches_project(&project, ""));
}

#[test]
fn reading_access_is_bounded_and_never_creates_or_edits_instructions() {
    let home = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let library = Library::open(home.path()).unwrap();
    let project = library.create_project(work.path(), Some("Work"), false).unwrap();
    let folder = open_registered(&project.path).unwrap();
    assert!(instruction_preview(&folder).unwrap().is_none());
    assert!(work.path().read_dir().unwrap().next().is_none());
    let agents = work.path().join("AGENTS.md");
    fs::write(&agents, "Project notes").unwrap();
    let (name, contents) = instruction_preview(&folder).unwrap().unwrap();
    assert_eq!(name, "AGENTS.md");
    assert_eq!(contents, "Project notes");
    assert!(folder_preview(&folder).unwrap().contains("AGENTS.md"));
    assert_eq!(fs::read_to_string(&agents).unwrap(), "Project notes");
    fs::write(work.path().join("MERCURY.md"), "Local rules").unwrap();
    assert_eq!(instruction_preview(&folder).unwrap().unwrap().1, "Local rules");
    fs::write(work.path().join("MERCURY.md"), vec![b'x'; 65_537]).unwrap();
    assert!(instruction_preview(&folder).is_err());
    let catalog = checked_catalog(&library, &project).unwrap();
    assert!(verify_intent(&catalog, &project, Intent::Folder(1)).is_none());
    library.set_project_archived(&project.id, true).unwrap();
    assert!(checked_catalog(&library, &project).is_none());
}

#[cfg(unix)]
#[test]
fn reading_instruction_preview_refuses_links_and_replaced_roots() {
    use std::os::unix::fs::symlink;
    let work = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    let path = work.path().canonicalize().unwrap();
    let outside = other.path().join("AGENTS.md");
    fs::write(&outside, "not in the project").unwrap();
    symlink(&outside, path.join("AGENTS.md")).unwrap();
    let folder = open_registered(&path).unwrap();
    assert!(instruction_preview(&folder).is_err());
    symlink(other.path(), path.join("linked")).unwrap();
    assert!(open_registered(&path.join("linked")).is_none());
}

#[test]
fn reading_explicit_open_rechecks_visibility_and_drops_old_completions() {
    isolated_ui_test(|| {
        let (mut app, _boot) = Mercury::new();
        crate::settings_surface_tests::settle_local_startup(&mut app);
        let folder = tempfile::tempdir().unwrap();
        let project = registered(&mut app, folder.path(), "Work");
        let library = app.library.clone().unwrap();
        let chat = saved(&library, &project, "Chat");
        let catalog = library.catalog_snapshot().unwrap();
        let open = Intent::Open(chat.id.clone());
        let existing = verify_intent(&catalog, &project, open.clone()).unwrap();
        let _ = browse(&mut app, Browse::Index);
        let _ = browse(&mut app, Browse::Detail(project.id.clone()));
        let ticket = app.project_browser.ticket;
        let rows = recent_chats(&catalog, &project.id);
        let _ = browse(&mut app, Browse::Loaded(ticket, rows));
        let _ = browse(&mut app, Browse::Act(ticket, open.clone()));
        let request = app.project_browser.pending.as_ref().unwrap().request;
        let before = app.current.clone();
        let _ = browse(&mut app, Browse::Index);
        let _ = browse(&mut app, Browse::Checked(request, Some(existing)));
        assert_eq!(app.current, before);
        assert_eq!(app.screen, crate::Screen::Projects);
        library.set_archived(&chat.id, true).unwrap();
        let updated = library.catalog_snapshot().unwrap();
        assert!(verify_intent(&updated, &project, open).is_none());
    });
}

#[test]
fn reading_scopes_are_bound_to_the_live_advertising_connection() {
    isolated_ui_test(|| {
        let (mut app, _boot) = Mercury::new();
        crate::settings_surface_tests::settle_local_startup(&mut app);
        let root = app.library.as_ref().unwrap().root().to_owned();
        let origin = "https://projects.invalid";
        app.connections.config.mode = crate::connections::Mode::Remote;
        app.connections.config.url = origin.into();
        let route = crate::remote::Route::Remote {
            origin: origin.into(),
            stock_base: None,
            profile: None,
            token: String::new(),
            binding: "fixture-a".into(),
            tls_ca: None,
            tls_pin: None,
        };
        let connection = crate::remote::Connection::new(root, route.clone(), app.config.clone());
        app.gateway_pool.insert(route.clone(), connection.clone());
        app.chat.connection = Some(connection);
        app.chat.remote_projects = vec![("p".into(), "Advertised".into())];
        app.chat.scopes_available = true;
        let _ = browse(&mut app, Browse::Index);
        assert!(advertised(&app));
        let ticket = app.project_browser.ticket;
        let scope = Browse::Scope(ticket, Some("p".into()));
        let _ = browse(&mut app, Browse::Scope(ticket, Some("invented".into())));
        assert!(app.chat.scope.is_none());
        app.running = true;
        let _ = browse(&mut app, scope.clone());
        assert!(app.chat.scope.is_none());
        app.running = false;
        app.chat.scopes_available = false;
        assert!(!advertised(&app));
        app.chat.scopes_available = true;
        app.connections.config.url = "https://another.invalid".into();
        assert!(!advertised(&app));
        app.connections.config.url = origin.into();
        app.gateway_pool.remove(&route);
        assert!(!advertised(&app));
        let _ = browse(&mut app, scope);
        assert!(app.chat.scope.is_none());
        assert_eq!(app.screen, crate::Screen::Projects);
    });
}

#[test]
fn reading_draft_edits_cancel_a_checked_send_without_losing_the_new_text() {
    isolated_ui_test(|| {
        let (mut app, _boot) = Mercury::new();
        crate::settings_surface_tests::settle_local_startup(&mut app);
        let folder = tempfile::tempdir().unwrap();
        let project = registered(&mut app, folder.path(), "Work");
        let _ = browse(&mut app, Browse::Index);
        let _ = browse(&mut app, Browse::Detail(project.id.clone()));
        assert!(app.project_browser.owns(&app, &project.id));
        let ticket = app.project_browser.ticket;
        let _ = browse(&mut app, Browse::Loaded(ticket, Some(vec![])));
        let _ = browse(&mut app, paste(ticket, "message"));
        let revision = app.project_browser.revision;
        let _ = browse(&mut app, Browse::Act(ticket, Intent::Send(revision)));
        let request = app.project_browser.pending.as_ref().unwrap().request;
        let _ = browse(&mut app, paste(ticket, " edited"));
        let task = browse(&mut app, Browse::Checked(request, Some(Verified::Start)));
        assert!(iced_runtime::task::into_stream(task).is_none());
        assert_eq!(app.project_browser.draft(&project.id), "message edited");
        assert!(app.project_browser.pending.is_none());
        assert!(app.project_browser.owns(&app, &project.id));
    });
}

#[test]
fn reading_breadcrumb_opens_its_own_detail_and_retires_late_results() {
    isolated_ui_test(|| {
        let (mut app, _boot) = Mercury::new();
        let folder = tempfile::tempdir().unwrap();
        let project = registered(&mut app, folder.path(), "Garden");
        let library = app.library.clone().unwrap();
        let chat = saved(&library, &project, "In Garden");
        app.current = Some(chat.clone());
        app.screen = crate::Screen::Chat;
        app.onboarding.open = false;
        let _ = app.update(project_message(Browse::Detail(project.id.clone())));
        assert!(app.project_browser.owns(&app, &project.id));
        let ticket = app.project_browser.ticket;
        let _ = app.update(project_message(paste(ticket, "project only")));
        let _ = app.update(Message::Navigate(crate::Screen::Chat));
        let _ = app.update(Message::Reading(crate::ReadingAction::More));
        let _ = app.update(project_message(Browse::Loaded(ticket, Some(Vec::new()))));
        assert!(app.more_open, "a worker result must not close a menu");
        assert!(app.project_browser.detail.is_none());
        assert_eq!(app.project_browser.draft(&project.id), "project only");
        assert_eq!(app.current, Some(chat));
        assert!(!app.chat.submitting);
    });
}

#[test]
fn reading_restoring_identical_text_cannot_revive_an_old_creation() {
    isolated_ui_test(|| {
        let (mut app, _boot) = Mercury::new();
        crate::settings_surface_tests::settle_local_startup(&mut app);
        let folder = tempfile::tempdir().unwrap();
        let project = registered(&mut app, folder.path(), "Garden");
        let _ = app.update(project_message(Browse::Index));
        let _ = app.update(project_message(Browse::Detail(project.id.clone())));
        let ticket = app.project_browser.ticket;
        let _ = app.update(project_message(paste(ticket, "hello")));
        let _ = app.start_project_chat(project.id.clone(), "hello".into());
        let request = app.project_start.as_ref().expect("explicit local start").request;
        let chat = app.library.as_ref().unwrap().create_session(Some(&project.id), None).unwrap();
        let _ = app.update(project_message(paste(ticket, "!")));
        let delete = text_editor::Action::Edit(text_editor::Edit::Backspace);
        let _ = app.update(project_message(Browse::Edit(ticket, delete)));
        assert_eq!(app.project_browser.draft(&project.id), "hello");
        let _ = app.update(Message::Reading(crate::ReadingAction::Created(request, Ok(chat.id.clone()))));
        assert_eq!(app.screen, crate::Screen::Projects);
        assert!(app.project_start.is_none());
        assert_ne!(app.chat.session_id(), Some(chat.id.as_str()));
        assert_eq!(app.project_browser.draft(&project.id), "hello");
    });
}

#[tokio::test]
async fn reading_browse_worker_returns_scoped_rows_without_changing_the_active_chat() {
    use iced::futures::StreamExt;
    if !crate::interaction_tests::in_isolated_profile() {
        return;
    }
    let (mut app, _boot) = Mercury::new();
    let folder = tempfile::tempdir().unwrap();
    let project = registered(&mut app, folder.path(), "Reading");
    let library = app.library.clone().unwrap();
    let chat = saved(&library, &project, "Only this row");
    let selected = library.selected_project().unwrap();
    let active = library.active_session().unwrap();
    let sessions = library.sessions(None).unwrap();
    let _ = browse(&mut app, Browse::Index);
    let ticket = app.project_browser.ticket;
    let task = browse(&mut app, Browse::Pick(ticket, project.id.clone()));
    let mut results = iced_runtime::task::into_stream(task).expect("catalog worker");
    let Some(iced_runtime::Action::Output(Message::Reading(crate::ReadingAction::Projects(result))))
        = results.next().await else { panic!("expected project catalog reply") };
    assert!(!format!("{result:?}").contains("Only this row"));
    let _ = browse(&mut app, result);
    let rows = app.project_browser.recents.as_ref().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].id, chat.id);
    assert_eq!(library.selected_project().unwrap(), selected);
    assert_eq!(library.active_session().unwrap(), active);
    assert_eq!(library.sessions(None).unwrap(), sessions);
    assert_eq!(app.screen, crate::Screen::Projects);
}
