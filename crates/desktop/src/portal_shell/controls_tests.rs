//! Interact with the actual Iced controls without executing a pane or plugin.
use super::*;
use crate::interaction_tests::{click_label, element_texts, isolated_ui_test};

fn reading_app() -> Mercury {
    let (mut app, _) = Mercury::new();
    app.artwork = None;
    app.reading = true;
    app.more_open = false;
    app.developer_open = false;
    app.appearance.preferences.controls = Default::default();
    app
}

fn place(app: &mut Mercury, control: Control, placement: Placement) {
    app.appearance.preferences.controls.set(control, placement);
}

#[test]
fn reading_sidebar_opens_projects_and_the_notification_tray_not_workspaces_or_cron() {
    isolated_ui_test(|| {
        let mut app = reading_app();
        let labels = element_texts(app.interface_nav());
        let captions: Vec<_> = labels.iter().filter(|s| s.len() > 3).map(String::as_str).collect();
        assert_eq!(captions, ["Projects", "Artifacts", "Routines", "Inbox", "Capabilities", "More"]);
        assert!(matches!(click_label(app.interface_nav(), "Projects").as_slice(),
            [Message::Reading(ReadingAction::Projects(project_discovery::Browse::Index))]));
        assert!(matches!(click_label(app.interface_nav(), "Routines").as_slice(),
            [Message::Navigate(Screen::Cron)]));
        assert!(matches!(click_label(app.interface_nav(), "Inbox").as_slice(),
            [Message::Tray(tray::Action::Toggle)]));
        assert!(matches!(click_label(app.interface_nav(), "More").as_slice(),
            [Message::Reading(ReadingAction::More)]));
        assert!(!app.tray.open && !app.more_open, "drawing and collecting messages never dispatch");
        app.more_open = true;
        assert!(matches!(click_label(app.interface_nav(), "Usage").as_slice(),
            [Message::SettingsView(settings::View::Billing)]));
        assert!(matches!(click_label(app.interface_nav(), "HUD mode").as_slice(),
            [Message::Hud(hud::Action::Toggle)]));
        assert!(matches!(click_label(app.interface_nav(), "Customize interface").as_slice(),
            [Message::Reading(ReadingAction::Customize)]));
    });
}

#[test]
fn reading_shortcut_rows_keep_their_distinct_native_routes() {
    isolated_ui_test(|| {
        let mut app = reading_app();
        app.more_open = true;
        for (label, expected) in [
            ("Artifacts", Screen::Artifacts), ("Capabilities", Screen::Tools),
            ("Messaging", Screen::Messaging), ("Webhooks", Screen::Webhooks),
            ("Profiles", Screen::Profiles), ("Agents", Screen::Agents),
            ("Star map", Screen::Starmap), ("Files", Screen::Files),
            ("Terminal", Screen::Terminal), ("Review changes", Screen::Git),
            ("Command Center", Screen::CommandCenter), ("Pets", Screen::Pets),
        ] {
            let messages = click_label(app.interface_nav(), label);
            assert!(matches!(messages.as_slice(), [Message::Navigate(screen)] if *screen == expected),
                "wrong route for {label}");
        }
        assert!(matches!(app.control_message(Control::Plugins), Message::Navigate(Screen::Tools)));
    });
}

#[test]
fn reading_more_can_recover_even_when_every_optional_destination_is_hidden() {
    isolated_ui_test(|| {
        let mut app = reading_app();
        place(&mut app, Control::Projects, Placement::More);
        place(&mut app, Control::Terminal, Placement::Visible);
        for reading in [true, false] {
            app.reading = reading;
            app.more_open = false;
            let collapsed = element_texts(app.interface_nav());
            assert!(!collapsed.iter().any(|s| s == "Projects"));
            assert!(collapsed.iter().any(|s| s == "Terminal"));
            app.more_open = true;
            let expanded = element_texts(app.interface_nav());
            for label in ["Projects", "Terminal"] {
                assert_eq!(expanded.iter().filter(|s| *s == label).count(), 1);
            }
        }
        for &control in Control::ALL {
            place(&mut app, control, Placement::Hidden);
        }
        for reading in [false, true] {
            app.reading = reading;
            let hidden = element_texts(app.interface_nav());
            for &control in Control::ALL {
                assert!(!hidden.iter().any(|s| s == control.label()));
            }
            assert!(matches!(click_label(app.interface_nav(), "More").as_slice(),
                [Message::Reading(ReadingAction::More)]));
            assert!(matches!(click_label(app.interface_nav(), "Customize interface").as_slice(),
                [Message::Reading(ReadingAction::Customize)]));
        }
        app.appearance.preferences.controls = Default::default();
        assert!(element_texts(app.interface_nav()).iter().any(|s| s == "Projects"));
    });
}

// Empty files in the isolated test profile exercise real page discovery. Never
// dispatch OpenPluginPage: the destination and exact source are the contract.
fn fixture_pages(app: &mut Mercury) {
    let root = app.library.as_ref().unwrap().root().join("desktop-plugins");
    for name in ["chart-one", "chart-two"] {
        let folder = root.join(name);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::File::create(folder.join("plugin.js")).unwrap();
    }
    let _ = capabilities::update(app, capabilities::Action::Show(capabilities::Page::Plugins));
    assert_eq!(app.capabilities.plugin_pages().len(), 2);
}

#[test]
fn reading_plugin_pages_move_as_a_group_and_stay_recoverable_in_capabilities() {
    isolated_ui_test(|| {
        let mut app = reading_app();
        app.more_open = true;
        assert!(!element_texts(app.interface_nav()).iter().any(|s| s == "Plugin pages"));
        fixture_pages(&mut app);
        for placement in [Placement::Visible, Placement::More, Placement::Hidden] {
            place(&mut app, Control::Plugins, placement);
            for expanded in [false, true] {
                app.more_open = expanded;
                let shown = placement == Placement::Visible || (expanded && placement == Placement::More);
                let labels = element_texts(app.interface_nav());
                for page in app.capabilities.plugin_pages() {
                    assert_eq!(labels.iter().filter(|s| *s == &page.id).count(), usize::from(shown));
                    if shown {
                        assert!(matches!(click_label(app.interface_nav(), &page.id).as_slice(),
                            [Message::OpenPluginPage(target)] if target == page));
                    }
                }
            }
        }
        let recovery = element_texts(capabilities::view(&app));
        assert!(recovery.iter().any(|s| s == "chart-one"));
        assert!(recovery.iter().any(|s| s == "chart-two"));
        assert!(app.plugin_page.is_none());
    });
}

#[test]
fn reading_developer_rail_is_opt_in_and_keeps_hidden_panes_out() {
    isolated_ui_test(|| {
        let mut app = reading_app();
        assert!(element_texts(app.reading_tools()).is_empty());
        app.developer_open = true;
        for (glyph, expected) in [("\u{ea83}", Screen::Files), ("\u{ea85}", Screen::Terminal),
            ("\u{ea99}", Screen::Git)]
        {
            let messages = click_label(app.reading_tools(), glyph);
            assert!(matches!(messages.as_slice(), [Message::Navigate(screen)] if *screen == expected));
        }
        app.right_pane = Some(RightPane::Terminal);
        place(&mut app, Control::Terminal, Placement::Hidden);
        assert!(!element_texts(app.reading_tools()).iter().any(|s| s == "\u{ea85}"));
        assert_eq!(app.right_pane, Some(RightPane::Terminal), "hiding does not close a live pane");
        assert!(matches!(click_label(app.reading_tools(), "\u{eab6}").as_slice(),
            [Message::Reading(ReadingAction::Developer)]));
    });
}
