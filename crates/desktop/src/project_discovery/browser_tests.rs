use super::*;
use crate::interaction_tests::isolated_ui_test;
use mercury_library::{Library, SessionSummary};

fn registered(app: &mut Mercury, folder: &Path, name: &str) -> Project {
    let library = app.library.as_ref().unwrap();
    let project = library.create_project(folder, Some(name), false).unwrap();
    app.projects = library.projects().unwrap();
    project
}

fn saved(library: &Library, project: &Project, title: &str) -> SessionSummary {
    let chat = library.create_session(Some(&project.id), Some(title)).unwrap();
    mercury_engine::Session::open(&chat.directory)
        .unwrap()
        .record_turn(mercury_engine::Turn {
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
        assert!(app.project_browser.draft().is_none());
        let ticket = app.project_browser.ticket;
        let _ = browse(&mut app, paste(ticket, "private second"));
        app.project_browser.leave();
        let _ = browse(&mut app, Browse::Index);
        let _ = browse(&mut app, Browse::Detail(first.id.clone()));
        assert_eq!(app.project_browser.draft().unwrap().text().trim(), "private first");
        app.project_browser.clear_draft(&first.id);
        assert!(app.project_browser.draft().is_none());
        let _ = browse(&mut app, Browse::Index);
        let _ = browse(&mut app, Browse::Detail(second.id));
        assert_eq!(app.project_browser.draft().unwrap().text().trim(), "private second");
    });
}
