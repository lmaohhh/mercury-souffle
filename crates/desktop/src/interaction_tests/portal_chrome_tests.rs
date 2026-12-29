//! Explicit Current-shell rail geometry and paint regressions.
use super::*;

#[test]
fn a_rail_button_shows_its_label_beside_it_on_the_side_that_faces_into_the_window() {
    isolated_ui_test(|| {
        let window = iced::Size::new(1220.0, 800.0);
        let (mut app, _boot) = Mercury::new();
        let _ = app.update(Message::PortalLayout { classic: false });
        let _ = app.update(Message::Onboarding(onboarding::Action::Close));
        // Terminal, the developer rail's second button: 30 wide in the middle of its column.
        let terminal = iced::Point::new(
            window.width - portal_shell::DEV_RAIL / 2.0,
            portal_shell::DEV_RAIL_TOP + 65.0,
        );
        let label = label_shown(app.view(), window, terminal);
        assert_eq!(
            label.x + label.width,
            terminal.x - 15.0 - 8.0,
            "the label ends a gap before the button"
        );
        assert!(
            label.x >= 0.0 && label.y < terminal.y && terminal.y < label.y + label.height,
            "and stays level with it"
        );
        // Chats, the global rail's first button: 36 wide in the middle of its column.
        let chats = iced::Point::new(portal_shell::RAIL / 2.0, 88.0);
        let label = label_shown(app.view(), window, chats);
        assert_eq!(
            label.x,
            chats.x + 18.0 + 8.0,
            "the label starts a gap after the button"
        );
        assert!(label.y < chats.y && chats.y < label.y + label.height);
    });
}

#[test]
fn the_developer_rail_fills_the_button_of_the_pane_that_is_open() {
    isolated_ui_test(|| {
        use iced_core::renderer::Headless;
        let (mut app, _boot) = Mercury::new();
        let _ = app.update(Message::PortalLayout { classic: false });
        let _ = app.update(Message::Onboarding(onboarding::Action::Close));
        app.right_pane = Some(RightPane::Files);
        let theme = ui::theme_for(app.dark);
        let mut renderer = iced::futures::executor::block_on(<iced::Renderer as Headless>::new(
            appearance::UI_FONT,
            16.into(),
            Some("tiny-skia"),
        ))
        .unwrap();
        let mut ui = iced_runtime::UserInterface::build(
            app.view(),
            iced::Size::new(1220.0, 800.0),
            iced_runtime::user_interface::Cache::new(),
            &mut renderer,
        );
        ui.draw(
            &mut renderer,
            &theme,
            &iced_core::renderer::Style {
                text_color: theme.palette().text,
            },
            iced::mouse::Cursor::Unavailable,
        );
        let pixels = renderer.screenshot(iced::Size::new(1220, 800), 1.0, iced::Color::BLACK);
        // A button's fill, in its corner clear of the glyph. The rail's buttons are 30 wide and 40 apart, from 10 under its top.
        let fill = |button: usize| {
            let (x, y) = (
                1220 - portal_shell::DEV_RAIL as usize / 2 - 11,
                portal_shell::DEV_RAIL_TOP as usize + 10 + 40 * button + 4,
            );
            pixels[(y * 1220 + x) * 4..][..4].to_vec()
        };
        // Library is never a pane, so its button shows the rail's plain fill over the same artwork.
        let apart = |button: usize| {
            fill(button)
                .iter()
                .zip(fill(3))
                .map(|(one, other)| u32::from(one.abs_diff(other)))
                .sum::<u32>()
        };
        let (files, terminal) = (apart(0), apart(1));
        assert!(
            files > 3 * terminal.max(2),
            "only Files is open: it is {files} from the plain fill, Terminal {terminal}"
        );
    });
}
