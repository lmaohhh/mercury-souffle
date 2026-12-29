//! Native composer/menu geometry and action regressions; no desktop window is opened.
use super::*;
use crate::interaction_tests::isolated_ui_test;
use iced_core::{Event, Rectangle, clipboard, mouse, renderer::Headless, widget::{Id, Operation}};

#[derive(Default)]
struct Texts(Vec<(String, Rectangle)>);
impl Operation for Texts {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) { operate(self); }
    fn text(&mut self, _: Option<&Id>, bounds: Rectangle, text: &str) {
        self.0.push((text.to_owned(), bounds));
    }
}
impl Texts {
    fn bounds(&self, label: &str) -> Rectangle {
        self.0.iter().find(|(text, _)| text == label).unwrap_or_else(|| panic!("missing {label}")).1
    }
}

fn menu_element(app: &Mercury) -> Element<'_, Message> {
    if app.hud.on { app.hud_view() } else { app.chat() }
}

fn check_menu(app: &Mercury, size: iced::Size, renderer: &mut iced::Renderer) {
    let mut ui = iced_runtime::UserInterface::build(menu_element(app), size, Default::default(), renderer);
    let mut texts = Texts::default();
    ui.operate(renderer, &mut texts);
    let plus = texts.bounds("\u{ea60}");
    let attach = texts.bounds("Attach file…");
    assert!((attach.x - plus.x).abs() < 40.0, "menu must follow the plus, not viewport left: {attach:?}, {plus:?}");
    let last = texts.bounds("Skills & Tools");
    if app.hud.on {
        assert!(attach.y > plus.y + plus.height, "HUD menu stays below its composer");
    } else {
        assert!(last.y + last.height < plus.y, "main menu stays above its composer");
    }
    for label in ["Attach file…", "Folders", "Files", "Skills & Tools"] {
        let bounds = texts.bounds(label);
        assert!(bounds.width > 0.0 && bounds.height > 0.0 && bounds.x >= 0.0 && bounds.y >= 0.0
            && bounds.x + bounds.width <= size.width && bounds.y + bounds.height <= size.height,
            "menu item must be inside the resized view: {label} {bounds:?}");
        let mut messages = Vec::new();
        let events = [Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)),
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))];
        let _ = ui.update(&events, mouse::Cursor::Available(bounds.center()), renderer, &mut clipboard::Null, &mut messages);
        let correct = match label {
            "Attach file…" => matches!(messages.as_slice(), [Message::Attachment(attachments::Action::Choose)]),
            "Folders" => matches!(messages.as_slice(), [Message::Navigate(Screen::Workspaces)]),
            "Files" => matches!(messages.as_slice(), [Message::Navigate(Screen::Files)]),
            _ => matches!(messages.as_slice(), [Message::Navigate(Screen::Tools)]),
        };
        assert!(correct, "the visible {label} hit target must retain its action: {messages:?}");
    }
}

#[test]
fn attachment_menu_tracks_the_composer_across_layouts_chats_and_resizes() {
    isolated_ui_test(|| {
        let (mut app, _) = Mercury::new();
        app.onboarding.open = false;
        app.chat = Default::default();
        app.composer = text_editor::Content::with_text("keep my draft");
        let mut renderer = iced::futures::executor::block_on(
            <iced::Renderer as Headless>::new(appearance::UI_FONT, 16.into(), Some("tiny-skia"))).unwrap();
        for layout in [Message::Reading(ReadingAction::Layout), Message::PortalLayout { classic: false },
            Message::PortalLayout { classic: true }] {
            let _ = app.update(layout);
            for populated in [false, true] {
                crate::screens::populate_sample_history(&mut app, usize::from(populated));
                for hud in [false, true] {
                    app.hud.on = hud;
                    app.attach_menu = false;
                    let _ = app.update(Message::ToggleAttach);
                    assert!(app.attach_menu);
                    for width in [420.0, 780.0, 1220.0, 2560.0] {
                        check_menu(&app, iced::Size::new(width, 900.0), &mut renderer);
                    }
                    let _ = app.update(Message::ToggleAttach);
                    assert!(!app.attach_menu);
                    assert_eq!(app.composer.text(), "keep my draft");
                }
            }
        }
    });
}
