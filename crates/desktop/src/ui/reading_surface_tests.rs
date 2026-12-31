//! Headless regression coverage for the two Reading surfaces reported by the owner.
use super::*;
use crate::{interaction_tests::isolated_ui_test, portal_shell::roles};
use iced_core::renderer::Headless;

mod composition;
mod composer;

fn pixels(element: Element<'_, Message>, app: &Mercury, renderer: &mut iced::Renderer) -> Vec<u8> {
    let size = iced::Size::new(800.0, 600.0);
    let theme = theme_for(app.dark);
    let mut ui = iced_runtime::UserInterface::build(element, size, Default::default(), renderer);
    let redraw = iced::Event::Window(iced::window::Event::RedrawRequested(
        std::time::Instant::now(),
    ));
    let _ = ui.update(
        &[redraw],
        iced::mouse::Cursor::Unavailable,
        renderer,
        &mut iced_core::clipboard::Null,
        &mut Vec::new(),
    );
    ui.draw(
        renderer,
        &theme,
        &iced_core::renderer::Style {
            text_color: theme.palette().text,
        },
        iced::mouse::Cursor::Unavailable,
    );
    renderer.screenshot(iced::Size::new(800, 600), 1.0, palette(app.dark).background)
}

fn count_color(pixels: &[u8], color: Color) -> usize {
    let byte = |channel: f32| (channel * 255.0).round() as u8;
    let expected = [byte(color.r), byte(color.g), byte(color.b)];
    pixels
        .chunks_exact(4)
        .filter(|pixel| {
            pixel[..3]
                .iter()
                .zip(expected)
                .all(|(a, b)| a.abs_diff(b) <= 1)
        })
        .count()
}

#[test]
fn reading_discovery_surfaces_render_the_resolved_palette_in_both_modes_and_explicit_skin() {
    isolated_ui_test(|| {
        let (mut app, _) = Mercury::new();
        let _ = app.update(Message::Onboarding(onboarding::Action::Close));
        app.chat = Default::default();
        let mut renderer = iced::futures::executor::block_on(<iced::Renderer as Headless>::new(
            appearance::UI_FONT,
            16.into(),
            Some("tiny-skia"),
        ))
        .unwrap();
        for custom_skin in [false, true] {
            if custom_skin {
                let _ = app.update(Message::Appearance(appearance::Action::Skin(
                    appearance::Skin::Catppuccin,
                )));
            }
            for mode in [
                appearance::Mode::Light,
                appearance::Mode::Dark,
                appearance::Mode::System,
            ] {
                let _ = app.update(Message::Appearance(appearance::Action::Mode(mode)));
                let _ = app.update(Message::SystemTheme(iced::theme::Mode::Dark));
                let p = palette(app.dark);
                let ideas = pixels(
                    starter::ideas_view(&app).expect("newcomer ideas"),
                    &app,
                    &mut renderer,
                );
                assert!(
                    count_color(&ideas, p.ink(0.05)) > 1000,
                    "idea cards use the effective Reading palette"
                );
                assert!(
                    count_color(&ideas, roles::ink(app.dark, 0.05)) < 100,
                    "no hardcoded navy/paper card fill"
                );
                app.tray.open = true;
                let tray = pixels(
                    tray::popover(&app, 16.0, 16.0).unwrap(),
                    &app,
                    &mut renderer,
                );
                assert!(
                    count_color(&tray, p.sidebar) > 1000,
                    "the actual tray panel follows the effective palette"
                );
                app.tray.open = false;
                let surface = roles::Discovery::new(true, app.dark);
                assert_eq!(surface.title_font(), appearance::reply_font());
                assert_eq!(surface.caption_font(), appearance::font());
            }
        }
        let _ = app.update(Message::Appearance(appearance::Action::Serif(Some(false))));
        assert_eq!(
            roles::Discovery::new(true, app.dark).title_font(),
            appearance::font()
        );
        let _ = app.update(Message::PortalLayout { classic: false });
        for dark in [false, true] {
            app.dark = dark;
            let ideas = pixels(starter::ideas_view(&app).unwrap(), &app, &mut renderer);
            assert!(
                count_color(&ideas, roles::ink(dark, 0.05)) > 1000,
                "Current keeps its original card paint"
            );
            let surface = roles::Discovery::new(false, dark);
            assert_eq!(surface.background(), roles::sidebar(dark));
            assert_eq!(surface.title_font(), appearance::DISPLAY_FONT);
            assert_eq!(surface.caption_font(), portal_shell::mono());
        }
    });
}
