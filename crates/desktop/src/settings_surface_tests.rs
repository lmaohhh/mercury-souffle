//! The settings surface's place in each shell: a card over the chat in the classic shell, so its
//! close button sits inside the window, clear of the frame's own close button, and a page in the
//! portal. Either way it is drawn once, and nothing floats over the plain chat.
use super::*;
use crate::interaction_tests::{element_texts, isolated_ui_test};

/// Settings and Import ride the same surface in both shells (ui.rs#view).
#[test]
fn settings_is_a_page_in_the_portal_and_a_card_over_the_chat_in_the_classic_shell() {
    isolated_ui_test(|| {
        let (mut app, _boot) = Mercury::new();
        let _ = app.update(Message::PortalLayout { classic: false });
        for (artwork, floating) in [(Some(shell_art::Artwork::Ascend), None), (None, Some("Provider".to_owned()))] {
            app.artwork = artwork;
            app.screen = Screen::Chat;
            let texts = element_texts(app.view());
            assert!(!texts.iter().any(|text| text == "About Mercury"), "no card floats over the chat (portal: {})", artwork.is_some());
            assert_eq!(app.floating_surface(), None, "portal: {}", artwork.is_some());
            let without = texts.iter().filter(|text| *text == "Keyboard Shortcuts").count();
            app.screen = Screen::Provider;
            app.settings_view = settings::View::Shortcuts;
            let texts = element_texts(app.view());
            // The nav row and the page title are drawn once each, by the one settings surface.
            assert_eq!(texts.iter().filter(|text| *text == "Keyboard Shortcuts").count(), without + 2, "portal: {}", artwork.is_some());
            assert_eq!(app.floating_surface(), floating, "portal: {}", artwork.is_some());
        }
    });
}

#[test]
fn reading_layout_round_trips_without_replacing_the_project_or_draft() {
    isolated_ui_test(|| {
        let (mut app, _) = Mercury::new();
        assert!(app.reading && app.artwork.is_none(), "an unsaved layout starts in Reading");
        let _ = app.update(Message::PortalArtwork(shell_art::Artwork::Ascend));
        let id = app.current.as_ref().map(|chat| chat.id.clone());
        let project = app.project.as_ref().map(|p| p.id.clone());
        app.composer = text_editor::Content::with_text("not sent");
        let _ = app.update(Message::Reading(ReadingAction::Layout));
        assert!(app.reading && app.artwork.is_none());
        assert_eq!(app.current.as_ref().map(|chat| chat.id.clone()), id);
        assert_eq!(app.project.as_ref().map(|p| p.id.clone()), project);
        assert_eq!(app.composer.text().trim_end(), "not sent");
        let (mut reopened, _) = Mercury::new();
        assert!(reopened.reading && reopened.artwork.is_none());
        let _ = reopened.update(Message::PortalLayout { classic: true });
        assert!(!reopened.reading && reopened.artwork.is_none());
        let _ = reopened.update(Message::PortalLayout { classic: false });
        assert!(!reopened.reading);
        assert_eq!(reopened.artwork, Some(shell_art::Artwork::Ascend));
        let _ = reopened.update(Message::Reading(ReadingAction::Layout));
        let _ = reopened.update(Message::PortalArtwork(shell_art::Artwork::Forest));
        let (again, _) = Mercury::new();
        assert!(!again.reading);
        assert_eq!(again.artwork, Some(shell_art::Artwork::Forest));
    });
}

#[test]
fn reading_projects_and_customize_work_without_opening_another_chat_in_any_layout() {
    isolated_ui_test(|| {
        let (mut app, _) = Mercury::new();
        for layout in [
            Message::PortalLayout { classic: false },
            Message::PortalLayout { classic: true },
            Message::Reading(ReadingAction::Layout),
        ] {
            let _ = app.update(layout);
            let current = app.current.as_ref().map(|chat| chat.id.clone());
            app.composer = text_editor::Content::with_text("return to this");
            let _ = app.palette_command(commands::Command::Navigate(Screen::Projects));
            assert_eq!(app.screen, Screen::Projects);
            assert_eq!(app.floating_surface(), None);
            assert_eq!(app.current.as_ref().map(|chat| chat.id.clone()), current);
            let _ = app.palette_command(commands::Command::Customize);
            assert_eq!(app.screen, Screen::Provider);
            assert!(app.settings_view == settings::View::Appearance && app.appearance.customize);
            assert_eq!(app.composer.text().trim_end(), "return to this");
        }
    });
}

#[test]
fn reading_protected_controls_cannot_be_hidden_by_navigation_preferences() {
    isolated_ui_test(|| {
        let (mut app, _) = Mercury::new();
        let _ = app.update(Message::Reading(ReadingAction::Layout));
        for control in appearance::Control::ALL.iter().copied() {
            app.appearance.preferences.controls.set(control, appearance::Placement::Hidden);
        }
        app.screen = Screen::Chat;
        app.sidebar_open = true;
        app.running = true;
        app.onboarding.open = false;
        app.error("Provider warning");
        let texts = element_texts(app.view());
        assert!(texts.iter().any(|line| line.contains("Provider warning")));
        assert!(!texts.iter().any(|line| line == "Projects"));
        app.screen = Screen::Projects;
        let status = element_texts(app.view());
        assert!(status.iter().any(|line| line == "Stop"));
        assert!(status.iter().any(|line| line == "Return to chat"));
        let _ = app.update(Message::Reading(ReadingAction::Customize));
        assert!(app.appearance.customize);
        let _ = app.update(Message::Appearance(appearance::Action::RestoreControls));
        assert_eq!(app.control_placement(appearance::Control::Projects), appearance::Placement::Visible);
    });
}

#[test]
fn reading_an_abandoned_project_cannot_create_or_submit_in_the_active_chat() {
    isolated_ui_test(|| {
        let (mut app, _) = Mercury::new();
        let folder = tempfile::tempdir().unwrap();
        let library = app.library.clone().unwrap();
        let project = library.create_project(folder.path(), Some("Garden"), false).unwrap();
        app.projects = library.projects().unwrap();
        settle_local_startup(&mut app);
        let _ = app.update(Message::Reading(ReadingAction::Projects(project_discovery::Browse::Index)));
        let _ = app.update(Message::Reading(ReadingAction::Projects(project_discovery::Browse::Detail(project.id.clone()))));
        assert!(app.project_browser.owns(&app, &project.id));
        app.composer = text_editor::Content::with_text("ordinary draft");
        let current = app.current.as_ref().map(|chat| chat.id.clone());
        let before = library.sessions(Some(&project.id)).unwrap().len();
        app.running = true;
        let _ = app.start_project_chat(project.id.clone(), String::new());
        assert!(app.project_start.is_none());
        app.running = false;
        let _ = app.start_project_chat(project.id.clone(), "stale contents".into());
        assert!(app.project_start.is_none());
        app.screen = Screen::Chat;
        let _ = app.start_project_chat(project.id.clone(), String::new());
        assert!(app.project_start.is_none());
        assert_eq!(app.current.as_ref().map(|chat| chat.id.clone()), current);
        assert_eq!(app.composer.text().trim_end(), "ordinary draft");
        assert_eq!(before, library.sessions(Some(&project.id)).unwrap().len());
    });
}

/// An empty profile launches session.create. Unpolled boot tasks leave the action
/// pending. Deliver its real update with a catalog-backed ID, never a live request.
pub(crate) fn settle_local_startup(app: &mut Mercury) {
    assert!(app.chat.project_busy(), "the initial creation is still pending");
    let summary = app.library.as_ref().unwrap().create_session(None, None).unwrap();
    let _ = app.update(Message::Gateway(app.run_id, remote::Update::Created(Ok(summary.id.clone()))));
    assert_eq!(app.chat.session_id(), Some(summary.id.as_str()));
    assert!(!app.chat.project_busy());
}

#[test]
fn reading_a_project_reply_is_consumed_once_by_its_request_only() {
    isolated_ui_test(|| {
        let (mut app, _) = Mercury::new();
        let folder = tempfile::tempdir().unwrap();
        let library = app.library.clone().unwrap();
        let project = library.create_project(folder.path(), Some("Garden"), false).unwrap();
        app.projects = library.projects().unwrap();
        let _ = app.update(Message::Reading(ReadingAction::Projects(project_discovery::Browse::Index)));
        let _ = app.update(Message::Reading(ReadingAction::Projects(project_discovery::Browse::Detail(project.id.clone()))));
        assert!(app.project_browser.owns(&app, &project.id));
        // A pending launch receipt blocks a second create even for an empty draft.
        let _ = app.start_project_chat(project.id.clone(), String::new());
        assert!(app.project_start.is_none());
        settle_local_startup(&mut app);
        assert_eq!(app.screen, Screen::Projects);
        assert!(app.project_browser.owns(&app, &project.id));
        assert!(app.idle_for_project());
        // This is an admission test. The returned network task is never executed.
        let _ = app.start_project_chat(project.id.clone(), String::new());
        let request = app.project_start.as_ref().expect("admitted local project").request;
        let _ = app.project_created(uuid::Uuid::new_v4(), Err("stale".into()));
        assert_eq!(app.project_start.as_ref().unwrap().request, request);
        let _ = app.project_created(request, Err("refused".into()));
        assert!(app.project_start.is_none());
        assert!(!app.chat.submitting);
        let _ = app.project_created(request, Ok("unrelated".into()));
        assert!(!app.chat.submitting);
        assert_eq!(app.screen, Screen::Projects);
        let _ = app.update(Message::NewChat);
        assert_eq!(app.screen, Screen::Chat, "an explicit new chat still navigates");
    });
}

#[test]
fn reading_places_projects_in_the_sidebar_more_or_neither_and_can_recover_it() {
    isolated_ui_test(|| {
        use appearance::{Action, Control, Placement};
        let (mut app, _) = Mercury::new();
        app.onboarding.open = false;
        app.screen = Screen::Chat;
        app.sidebar_open = true;
        let _ = app.update(Message::Reading(ReadingAction::Layout));
        let visible = |app: &Mercury| element_texts(app.view()).iter().any(|s| s == "Projects");
        assert!(visible(&app));
        let _ = app.update(Message::Appearance(Action::Place(Control::Projects, Placement::More)));
        assert!(!visible(&app));
        let _ = app.update(Message::Reading(ReadingAction::More));
        assert!(visible(&app));
        let _ = app.update(Message::Appearance(Action::Place(Control::Projects, Placement::Hidden)));
        assert!(!visible(&app));
        let _ = app.update(Message::Appearance(Action::RestoreControls));
        assert!(visible(&app));
        let _ = app.update(Message::Reading(ReadingAction::Developer));
        assert!(app.developer_open);
        let _ = app.update(Message::Reading(ReadingAction::Recents));
        assert!(app.recents_collapsed);
        let _ = app.update(Message::TogglePinnedSection);
        assert!(app.pinned_collapsed);
    });
}

#[test]
fn reading_new_chat_selects_once_and_typing_does_not_rotate_or_submit_it() {
    isolated_ui_test(|| {
        let (mut app, _) = Mercury::new();
        app.onboarding.open = false;
        settle_local_startup(&mut app);
        app.screen = Screen::Chat;
        let _ = app.update(Message::Reading(ReadingAction::Layout));
        let title = app.appearance.reading_greeting().expect("enabled");
        assert_ne!(title, "Hello");
        assert!(!title.contains("{name}"));
        assert!(app.composer.text().is_empty());
        assert!(element_texts(starter::greeting(&app).unwrap()).contains(&title));
        let _ = app.update(Message::NewChat);
        let next = app.appearance.reading_greeting().unwrap();
        assert_ne!(
            next, title,
            "even reusing a blank tab starts a new greeting"
        );
        let _ = app.update(Message::Edit(text_editor::Action::Edit(
            text_editor::Edit::Insert('x'),
        )));
        let _ = app.update(Message::Reading(ReadingAction::ComposerTools));
        let _ = app.update(Message::Reading(ReadingAction::ComposerTools));
        assert_eq!(app.appearance.reading_greeting(), Some(next));
        assert_eq!(app.composer.text(), "x");
        assert!(app.history.turns.is_empty());
        assert!(!app.chat.submitting);
    });
}

#[test]
fn reading_search_and_extras_do_not_replace_the_editor_or_change_the_chat() {
    isolated_ui_test(|| {
        let (mut app, _) = Mercury::new();
        app.screen = Screen::Chat;
        app.onboarding.open = false;
        let _ = app.update(Message::Reading(ReadingAction::Layout));
        app.composer = text_editor::Content::with_text("keep this text");
        let current = app.current.as_ref().map(|chat| chat.id.clone());
        for action in [Message::ToggleChatSearch, Message::Reading(ReadingAction::ComposerTools)] {
            let _ = app.update(action);
            let _ = element_texts(app.view());
            assert_eq!(app.current.as_ref().map(|chat| chat.id.clone()), current);
            assert_eq!(app.composer.text().trim_end(), "keep this text");
        }
        assert!(app.chat_search && app.composer_tools);
    });
}

#[test]
fn reading_more_dismisses_on_the_tray_and_on_same_screen_navigation() {
    isolated_ui_test(|| {
        let (mut app, _) = Mercury::new();
        app.onboarding.open = false;
        for layout in [Message::PortalLayout { classic: false }, Message::PortalLayout { classic: true },
            Message::Reading(ReadingAction::Layout)] {
            let _ = app.update(layout);
            app.screen = Screen::Chat;
            let _ = app.update(Message::Reading(ReadingAction::More));
            assert!(app.more_open);
            let _ = app.update(Message::Navigate(Screen::Chat));
            assert!(!app.more_open);
            let _ = app.update(Message::Reading(ReadingAction::More));
            let _ = app.update(Message::Tray(tray::Action::Toggle));
            assert!(app.tray.open && !app.more_open);
            let _ = app.update(Message::Tray(tray::Action::Close));
        }
    });
}

#[test]
fn reading_keeps_a_working_stop_next_to_an_unsent_followup_in_all_layouts() {
    use crate::interaction_tests::click_label;
    isolated_ui_test(|| {
        let (mut app, _) = Mercury::new();
        app.onboarding.open = false;
        for layout in [Message::PortalLayout { classic: false }, Message::PortalLayout { classic: true },
            Message::Reading(ReadingAction::Layout)] {
            let _ = app.update(layout);
            app.running = true;
            for &control in appearance::Control::ALL {
                app.appearance.preferences.controls.set(control, appearance::Placement::Hidden);
            }
            app.composer = text_editor::Content::with_text("follow-up");
            assert!(matches!(click_label(app.composer_view(), "Stop").as_slice(), [Message::Stop]));
            assert_eq!(app.composer.text(), "follow-up");
        }
    });
}
