//! Real Reading composer events and pixels, without a window or OS IME.
use super::*;
use iced::advanced::{input_method, widget::operation::focusable};
use iced_core::{Event, Rectangle, clipboard, mouse, widget::{Id, Operation}};
use iced_runtime::{UserInterface, user_interface::{Cache, State}};

type Ui<'a> = UserInterface<'a, Message, iced::Theme, iced::Renderer>;

fn reading_app() -> Mercury {
    crate::screens::register_desktop_fonts();
    let (mut app, _) = Mercury::new();
    app.onboarding.open = false;
    app.chat = Default::default();
    let _ = app.update(Message::Reading(ReadingAction::Layout));
    let _ = app.update(Message::Appearance(appearance::Action::ChatScale(100)));
    assert!(app.reading && !app.hud.on && app.artwork.is_none());
    app
}

fn renderer() -> iced::Renderer {
    iced::futures::executor::block_on(<iced::Renderer as Headless>::new(
        appearance::UI_FONT, 16.into(), Some("tiny-skia"),
    )).unwrap()
}

#[derive(Default)]
struct EditorBounds(Option<Rectangle>);
impl Operation for EditorBounds {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) { operate(self); }
    fn focusable(&mut self, id: Option<&Id>, bounds: Rectangle,
        _: &mut dyn iced_core::widget::operation::Focusable) {
        if id == Some(&Id::new(COMPOSER_ID)) {
            assert!(self.0.replace(bounds).is_none(), "one actual composer");
        }
    }
}

fn build<'a>(app: &'a Mercury, cache: Cache, renderer: &mut iced::Renderer) -> Ui<'a> {
    let mut ui = UserInterface::build(app.composer_view(), iced::Size::new(800., 260.), cache, renderer);
    ui.operate(renderer, &mut focusable::focus(Id::new(COMPOSER_ID)));
    ui
}

fn bounds(ui: &mut Ui<'_>, renderer: &iced::Renderer) -> Rectangle {
    let mut probe = EditorBounds::default();
    ui.operate(renderer, &mut probe);
    probe.0.expect("actual editor bounds")
}

fn redraw() -> Event {
    Event::Window(iced::window::Event::RedrawRequested(std::time::Instant::now()))
}

fn preedit(text: &str, selected: Option<std::ops::Range<usize>>) -> Event {
    Event::InputMethod(input_method::Event::Preedit(text.into(), selected))
}

fn dispatch(ui: &mut Ui<'_>, renderer: &mut iced::Renderer, events: &[Event])
    -> (iced::advanced::InputMethod, Vec<Message>, Vec<iced_core::event::Status>) {
    let mut messages = Vec::new();
    let (state, statuses) = ui.update(events, mouse::Cursor::Unavailable, renderer,
        &mut clipboard::Null, &mut messages);
    let State::Updated { input_method, .. } = state else { panic!("unexpected stale UI"); };
    (input_method, messages, statuses)
}

#[derive(Debug, PartialEq)]
struct Crop { width: usize, height: usize, bytes: Vec<u8> }
fn crop(ui: &mut Ui<'_>, renderer: &mut iced::Renderer, dark: bool) -> Crop {
    let rect = bounds(ui, renderer);
    let theme = theme_for(dark);
    ui.draw(renderer, &theme, &iced_core::renderer::Style { text_color: theme.palette().text },
        mouse::Cursor::Unavailable);
    let image = renderer.screenshot(iced::Size::new(800, 260), 1.0, palette(dark).background);
    let (left, top) = (rect.x.ceil() as usize, rect.y.ceil() as usize);
    let (right, bottom) = ((rect.x + rect.width).floor() as usize, (rect.y + rect.height).floor() as usize);
    assert!(left < right && top < bottom && right <= 800 && bottom <= 260);
    let bytes = (top..bottom).flat_map(|y| image[(y * 800 + left) * 4..(y * 800 + right) * 4].iter().copied()).collect();
    Crop { width: right - left, height: bottom - top, bytes }
}

fn assert_glyph_body_visible(crop: &Crop) {
    let sample = (4 * crop.width + crop.width - 4) * 4;
    let background = &crop.bytes[sample..sample + 4];
    let glyph_body_rows = 4..crop.height.saturating_sub(9);
    assert!(glyph_body_rows.flat_map(|y| (3..crop.width - 3).map(move |x| (y * crop.width + x) * 4))
        .any(|at| &crop.bytes[at..at + 4] != background),
        "composing glyphs must paint above the underline, with no caret to satisfy the oracle");
}

fn assert_local_ime(ime: &iced::advanced::InputMethod) {
    assert!(matches!(ime, iced::advanced::InputMethod::Enabled { preedit: None, .. }),
        "Reading paints composition locally, without disabling IME: {ime:?}");
}

#[test]
fn reading_ime_preedit_is_visible_and_does_not_leave_the_placeholder() {
    isolated_ui_test(|| {
        let app = reading_app();
        let mut renderer = renderer();
        let mut ui = build(&app, Cache::new(), &mut renderer);
        let _ = dispatch(&mut ui, &mut renderer, &[redraw()]);
        let idle = crop(&mut ui, &mut renderer, app.dark);
        let (ime, messages, _) = dispatch(&mut ui, &mut renderer, &[
            Event::InputMethod(input_method::Event::Opened), preedit("ế", Some(0..3)), redraw(),
        ]);
        assert!(messages.is_empty());
        let first = crop(&mut ui, &mut renderer, app.dark);
        assert_glyph_body_visible(&first);
        assert_ne!(first, idle, "live composition must replace the empty-field paint");
        let _ = dispatch(&mut ui, &mut renderer, &[preedit("à", Some(0..2)), redraw()]);
        let second = crop(&mut ui, &mut renderer, app.dark);
        assert_glyph_body_visible(&second);
        assert_ne!(first, second, "hiding all text is not a composition fix");
        // A single Vietnamese glyph cannot cover the remainder of the placeholder.
        // Derive the flat field color from a visibly empty far-right pixel, not a theme guess.
        let sample = (4 * idle.width + idle.width - 4) * 4;
        let background = &idle.bytes[sample..sample + 4];
        let mut idle_placeholder_pixels = 0;
        for y in 4..first.height.saturating_sub(4) {
            let tail = (y * first.width + 24) * 4..((y + 1) * first.width - 3) * 4;
            idle_placeholder_pixels += idle.bytes[tail.clone()].chunks_exact(4)
                .filter(|pixel| *pixel != background).count();
            assert!(first.bytes[tail.clone()].chunks_exact(4).all(|pixel| pixel == background),
                "placeholder paint leaked beside active composition");
            assert_eq!(first.bytes[tail.clone()], second.bytes[tail]);
        }
        assert!(idle_placeholder_pixels > 0, "fixture must detect a leaked idle placeholder");
        assert_local_ime(&ime);
        assert!(app.composer.is_empty() && app.composer.selection().is_none());
    });
}

#[test]
fn reading_ime_unicode_ranges_change_only_the_composition_decoration() {
    isolated_ui_test(|| {
        let app = reading_app();
        let mut renderer = renderer();
        for (text, all, part) in [
            ("tiếng", 0..7, 2..5),
            ("tie\u{0302}\u{0301}ng", 0..9, 2..7),
            ("🙂 tiếng", 0..12, 7..10),
        ] {
            let mut ui = build(&app, Cache::new(), &mut renderer);
            let _ = dispatch(&mut ui, &mut renderer, &[
                Event::InputMethod(input_method::Event::Opened), preedit(text, Some(all)), redraw(),
            ]);
            let whole = crop(&mut ui, &mut renderer, app.dark);
            assert_glyph_body_visible(&whole);
            let _ = dispatch(&mut ui, &mut renderer, &[preedit(text, Some(part)), redraw()]);
            let selected = crop(&mut ui, &mut renderer, app.dark);
            assert_eq!((whole.width, whole.height), (selected.width, selected.height));
            let glyph_end = (whole.height.saturating_sub(9)) * whole.width * 4;
            assert_eq!(whole.bytes[..glyph_end], selected.bytes[..glyph_end],
                "a composition range is not an inverse-video selection block");
            assert_ne!(whole.bytes, selected.bytes, "range-only changes must repaint the underline");
            let (ime, messages, _) = dispatch(&mut ui, &mut renderer, &[preedit(text, None), redraw()]);
            assert_local_ime(&ime);
            assert!(messages.is_empty() && app.composer.is_empty());
        }
    });
}

#[test]
fn reading_ime_commit_inserts_exact_unicode_once_and_clears_presentation() {
    isolated_ui_test(|| {
        let mut app = reading_app();
        let mut renderer = renderer();
        for text in ["tiếng", "tie\u{0302}\u{0301}ng", "🙂 tiếng"] {
            app.composer = text_editor::Content::new();
            let mut ui = build(&app, Cache::new(), &mut renderer);
            let (_, messages, _) = dispatch(&mut ui, &mut renderer, &[
                Event::InputMethod(input_method::Event::Opened), preedit(text, None),
                Event::InputMethod(input_method::Event::Commit(text.into())), redraw(),
            ]);
            assert!(matches!(messages.as_slice(),
                [Message::Edit(text_editor::Action::Edit(text_editor::Edit::Paste(value)))]
                if value.as_bytes() == text.as_bytes()), "{messages:?}");
            let cache = ui.into_cache();
            for message in messages { let _ = app.update(message); }
            assert_eq!(app.composer.text().as_bytes(), text.as_bytes());
            let mut ui = build(&app, cache, &mut renderer);
            let (ime, more, _) = dispatch(&mut ui, &mut renderer, &[redraw()]);
            assert_local_ime(&ime);
            assert!(more.is_empty());
        }
    });
}

#[test]
fn reading_ime_cancel_and_focus_loss_cannot_resurrect_preedit() {
    isolated_ui_test(|| {
        let app = reading_app();
        let mut renderer = renderer();
        for cancel in [preedit("", None), Event::InputMethod(input_method::Event::Closed),
            Event::Window(iced::window::Event::Unfocused)] {
            let mut ui = build(&app, Cache::new(), &mut renderer);
            let _ = dispatch(&mut ui, &mut renderer, &[redraw()]);
            let idle = crop(&mut ui, &mut renderer, app.dark);
            let _ = dispatch(&mut ui, &mut renderer, &[preedit("tiếng", Some(0..7)), redraw()]);
            let (_, messages, _) = dispatch(&mut ui, &mut renderer, &[
                cancel, Event::Window(iced::window::Event::Focused), redraw(),
            ]);
            assert!(messages.is_empty());
            assert_eq!(idle, crop(&mut ui, &mut renderer, app.dark));
        }
        let mut ui = build(&app, Cache::new(), &mut renderer);
        let _ = dispatch(&mut ui, &mut renderer, &[preedit("tiếng", None), redraw()]);
        ui.operate(&renderer, &mut focusable::unfocus());
        ui.operate(&renderer, &mut focusable::focus(Id::new(COMPOSER_ID)));
        let (ime, messages, _) = dispatch(&mut ui, &mut renderer, &[redraw()]);
        assert_local_ime(&ime);
        assert!(messages.is_empty() && app.composer.is_empty());
    });
}

fn enter(modifiers: iced::keyboard::Modifiers) -> Event {
    use iced::keyboard::{self, Key, key::{Code, Named, Physical}};
    Event::Keyboard(keyboard::Event::KeyPressed {
        key: Key::Named(Named::Enter), modified_key: Key::Named(Named::Enter),
        physical_key: Physical::Code(Code::Enter), location: keyboard::Location::Standard,
        modifiers, text: None, repeat: false,
    })
}

#[test]
fn reading_ime_owns_enter_until_the_composition_finishes() {
    isolated_ui_test(|| {
        let app = reading_app();
        let mut renderer = renderer();
        let mut ui = build(&app, Cache::new(), &mut renderer);
        let _ = dispatch(&mut ui, &mut renderer, &[preedit("tiếng", None), redraw()]);
        for modifiers in [iced::keyboard::Modifiers::empty(), iced::keyboard::Modifiers::SHIFT,
            iced::keyboard::Modifiers::CTRL, iced::keyboard::Modifiers::ALT] {
            let (_, messages, statuses) = dispatch(&mut ui, &mut renderer, &[enter(modifiers)]);
            assert!(messages.is_empty(), "composition must own Enter: {messages:?}");
            assert_eq!(statuses, [iced_core::event::Status::Captured]);
        }
        let (_, messages, _) = dispatch(&mut ui, &mut renderer, &[
            preedit("", None), enter(iced::keyboard::Modifiers::empty()),
        ]);
        assert!(matches!(messages.as_slice(), [Message::Send]));
    });
}

#[test]
fn reading_ime_presenter_is_scoped_to_the_reading_surface() {
    isolated_ui_test(|| {
        let mut app = reading_app();
        let mut renderer = renderer();
        for (layout, local) in [
            (Message::Reading(ReadingAction::Layout), true),
            (Message::PortalLayout { classic: true }, false),
            (Message::PortalLayout { classic: false }, false),
        ] {
            let _ = app.update(layout);
            let mut ui = build(&app, Cache::new(), &mut renderer);
            let (ime, messages, _) = dispatch(&mut ui, &mut renderer, &[
                Event::InputMethod(input_method::Event::Opened), preedit("tiếng", Some(0..7)), redraw(),
            ]);
            assert!(messages.is_empty());
            if local { assert_local_ime(&ime); }
            else { assert!(matches!(ime, iced::advanced::InputMethod::Enabled { preedit: Some(_), .. })); }
        }
    });
}

#[derive(Default)]
struct MemoryClipboard(Option<String>);
impl iced::advanced::Clipboard for MemoryClipboard {
    fn read(&self, _: clipboard::Kind) -> Option<String> { self.0.clone() }
    fn write(&mut self, _: clipboard::Kind, value: String) { self.0 = Some(value); }
}

#[test]
fn reading_ime_presenter_keeps_real_selection_paint_and_copy() {
    isolated_ui_test(|| {
        use iced::keyboard::{self, Key, key::{Code, Physical}};
        let mut app = reading_app();
        app.composer = text_editor::Content::with_text("giữ nguyên tiếng Việt");
        let mut renderer = renderer();
        let mut ui = build(&app, Cache::new(), &mut renderer);
        let _ = dispatch(&mut ui, &mut renderer, &[redraw()]);
        let plain = crop(&mut ui, &mut renderer, app.dark);
        let cache = ui.into_cache();
        let _ = app.update(Message::ComposerSelectAll);
        let mut ui = build(&app, cache, &mut renderer);
        let _ = dispatch(&mut ui, &mut renderer, &[redraw()]);
        let selected = crop(&mut ui, &mut renderer, app.dark);
        let changed_columns = (0..plain.width).filter(|x| {
            (0..plain.height).any(|y| {
                let at = (y * plain.width + x) * 4;
                plain.bytes[at..at + 4] != selected.bytes[at..at + 4]
            })
        }).count();
        assert!(changed_columns > 20, "real selection paint cannot be replaced by a caret-only change");
        let mut clipboard = MemoryClipboard::default();
        let mut messages = Vec::new();
        let copy = Event::Keyboard(keyboard::Event::KeyPressed {
            key: Key::Character("c".into()), modified_key: Key::Character("c".into()),
            physical_key: Physical::Code(Code::KeyC), location: keyboard::Location::Standard,
            modifiers: keyboard::Modifiers::CTRL, text: None, repeat: false,
        });
        let _ = ui.update(&[copy], mouse::Cursor::Unavailable, &mut renderer, &mut clipboard, &mut messages);
        assert!(messages.is_empty());
        assert_eq!(clipboard.0.as_deref(), Some("giữ nguyên tiếng Việt"));
        assert_eq!(app.composer.selection().as_deref(), Some("giữ nguyên tiếng Việt"));
    });
}
