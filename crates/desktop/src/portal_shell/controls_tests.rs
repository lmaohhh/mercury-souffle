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

fn portal_app() -> Mercury {
    let mut app = reading_app();
    app.reading = false;
    app.artwork = Some(shell_art::Artwork::Ascend);
    app
}

fn rail_icons(app: &Mercury) -> Vec<String> {
    let mut icons = element_texts(app.global_rail());
    icons.extend(element_texts(app.developer_rail()));
    icons
}

#[test]
fn reading_portal_rails_show_each_direct_destination_once_and_keep_recovery() {
    isolated_ui_test(|| {
        let mut app = portal_app();
        app.developer_open = true;
        assert!(element_texts(app.reading_tools()).is_empty(), "Portal has its own rail");
        place(&mut app, Control::Pets, Placement::Visible);
        let icons = rail_icons(&app);
        for &control in Control::ALL {
            let glyph = element_texts(icon(control.glyph(), 15, Color::BLACK).into()).pop().unwrap();
            let count = icons.iter().filter(|s| *s == &glyph).count();
            assert_eq!(count, usize::from(control != Control::Plugins), "{control:?}");
            place(&mut app, control, Placement::Hidden);
        }
        let hidden = rail_icons(&app);
        for glyph in ["\u{eac7}", "\u{ea7c}", "\u{eb51}"] {
            assert!(hidden.iter().any(|s| s == glyph), "Chats, More and Settings survive");
        }
        assert!(!hidden.iter().any(|s| s == "\u{ea85}" || s == "\u{eaa2}"));
        assert!(matches!(click_label(app.global_rail(), "\u{ea7c}").as_slice(),
            [Message::Reading(ReadingAction::More)]));
        assert!(matches!(click_label(app.global_rail(), "\u{eb51}").as_slice(),
            [Message::Navigate(Screen::Provider)]));
        app.more_open = true;
        let frame = app.portal_frame(Space::new().into(), false, None);
        assert!(matches!(click_label(frame, "Customize interface").as_slice(),
            [Message::Reading(ReadingAction::Customize)]));
    });
}

#[test]
fn reading_portal_moved_destinations_leave_both_rails_and_open_from_the_drawer() {
    isolated_ui_test(|| {
        let mut app = portal_app();
        for control in [Control::Projects, Control::Terminal, Control::Inbox, Control::Usage] {
            place(&mut app, control, Placement::More);
        }
        let icons = rail_icons(&app);
        for glyph in ["\u{eb46}", "\u{ea85}", "\u{eaa2}", "\u{ebe2}"] {
            assert!(!icons.iter().any(|s| s == glyph));
        }
        assert!(!element_texts(app.portal_frame(Space::new().into(), false, None))
            .iter().any(|s| s == "Customize interface"));
        app.more_open = true;
        let click = |label: &str| click_label(app.portal_frame(Space::new().into(), false, None), label);
        assert!(matches!(click("Projects").as_slice(),
            [Message::Reading(ReadingAction::Projects(project_discovery::Browse::Index))]));
        assert!(matches!(click("Terminal").as_slice(), [Message::Navigate(Screen::Terminal)]));
        assert!(matches!(click("Inbox").as_slice(), [Message::Tray(tray::Action::Toggle)]));
        assert!(matches!(click("Usage").as_slice(), [Message::SettingsView(settings::View::Billing)]));
    });
}

#[test]
fn reading_portal_more_preserves_keyboard_focus_in_the_stage() {
    use iced::advanced::widget::{Tree, tree::Tag};
    type Input = text_input::State<<iced::Renderer as iced::advanced::text::Renderer>::Paragraph>;
    fn input(tree: &mut Tree) -> Option<&mut Input> {
        if tree.tag == Tag::of::<Input>() { return Some(tree.state.downcast_mut::<Input>()); }
        tree.children.iter_mut().find_map(input)
    }
    fn frame(app: &Mercury) -> Element<'_, Message> {
        let field = text_input("", "").on_input(Message::Search);
        app.portal_frame(field.into(), false, None)
    }
    isolated_ui_test(|| {
        let mut app = portal_app();
        let mut tree = Tree::new(frame(&app).as_widget());
        input(&mut tree).unwrap().focus();
        for open in [true, false] {
            app.more_open = open;
            tree.diff(frame(&app).as_widget());
            assert!(input(&mut tree).unwrap().is_focused(), "focus lost with More open={open}");
        }
    });
}

#[test]
fn reading_portal_bell_stays_level_with_the_tray_when_usage_moves() {
    isolated_ui_test(|| {
        let mut app = portal_app();
        let bell_y = |app: &Mercury| interaction_tests::element_text_layout(app.global_rail())
            .into_iter().find(|(text, _)| text == "\u{eaa2}").unwrap().1.center().y;
        let original = bell_y(&app);
        for placement in [Placement::More, Placement::Hidden, Placement::Visible] {
            place(&mut app, Control::Usage, placement);
            assert_eq!(bell_y(&app), original);
            assert!(matches!(click_label(app.global_rail(), "\u{eaa2}").as_slice(),
                [Message::Tray(tray::Action::Toggle)]));
        }
    });
}

#[test]
fn reading_portal_plugin_controls_follow_live_pages_not_the_group_fallback() {
    isolated_ui_test(|| {
        let mut app = portal_app();
        fixture_pages(&mut app);
        for &control in Control::ALL {
            place(&mut app, control, Placement::Hidden);
        }
        place(&mut app, Control::Plugins, Placement::Visible);
        assert_eq!(rail_icons(&app).iter().filter(|s| *s == "\u{eae6}").count(), 2);
        assert!(matches!(click_label(app.global_rail(), "\u{eae6}").as_slice(),
            [Message::OpenPluginPage(page)] if page.id == "chart-one"));
        place(&mut app, Control::Plugins, Placement::More);
        app.more_open = true;
        assert!(!rail_icons(&app).iter().any(|s| s == "\u{eae6}"));
        let frame = app.portal_frame(Space::new().into(), false, None);
        assert!(matches!(click_label(frame, "chart-two").as_slice(),
            [Message::OpenPluginPage(page)] if page.id == "chart-two"));
        place(&mut app, Control::Plugins, Placement::Hidden);
        let frame = app.portal_frame(Space::new().into(), false, None);
        assert!(!element_texts(frame).iter().any(|s| s.starts_with("chart-")));
        assert_eq!(app.capabilities.plugin_pages().len(), 2);
    });
}

#[test]
fn reading_local_profiles_shortcut_cannot_override_a_stock_agent_switch() {
    isolated_ui_test(|| {
        let mut app = portal_app();
        assert!(matches!(app.sidebar_agents_control(false), Some(Message::Navigate(Screen::Profiles))));
        assert!(app.sidebar_agents_control(true).is_none(), "a host serving no agents has no picker");
        app.connections.stock_profiles.push(remote::StockProfile { name: "worker".into(), model: None });
        for placement in [Placement::More, Placement::Hidden] {
            place(&mut app, Control::Profiles, placement);
            assert!(app.sidebar_agents_control(false).is_none());
            assert!(matches!(app.sidebar_agents_control(true), Some(Message::ToggleAgentsMenu)));
        }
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
