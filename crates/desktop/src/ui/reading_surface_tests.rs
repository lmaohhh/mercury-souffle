//! Headless regression coverage for the two Reading surfaces reported by the owner.
use super::*;
use crate::{interaction_tests::isolated_ui_test, portal_shell::roles};
use iced_core::renderer::Headless;

mod composition {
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
}
mod composer {
    //! Reading composer autosize regression tests.
    //!
    //! Intended selector: `ui::reading_surface_tests::composer::reading_composer_`.
    //! Height intervals are literal outer-editor contract examples at 100% chat scale,
    //! independent of production height helpers, cap constants, and hard-line counts.

    use super::*;
    use iced_core::{
        Event, Rectangle, Size, clipboard, mouse,
        renderer::Headless,
        widget::{Id, Operation, operation::Focusable, operation::focusable},
    };
    use iced_runtime::{UserInterface, user_interface::Cache};

    const NARROW: f32 = 420.0;
    const WIDE: f32 = 1220.0;
    const PANE_HEIGHT: f32 = 900.0;
    const WRAPPING_DRAFT: &str =
        "alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu";

    type ChatUi<'a> = UserInterface<'a, Message, iced::Theme, iced::Renderer>;

    fn reading_app() -> Mercury {
        // Bootstrap, persistence, focus, and draft-save tasks are deliberately not polled.
        let (mut app, _bootstrap) = Mercury::new();
        let _ = app.update(Message::Onboarding(onboarding::Action::Close));
        let _ = app.update(Message::Reading(ReadingAction::Layout));
        let _ = app.update(Message::Appearance(appearance::Action::ChatScale(100)));
        let _ = app.update(Message::Appearance(appearance::Action::FontFamily(
            "Mona Sans".into(),
        )));
        app.hud.on = false;
        app.chat = Default::default();
        app.current = None;
        app.history.turns.clear();
        app.running = false;
        app.approvals.clear();
        app.attach_menu = false;
        app.composer_tools = false;
        app.composer_menu = false;
        app.reasoning.anchor = None;
        app.composer = text_editor::Content::new();
        assert!(app.reading, "fixture must select the Reading surface");
        assert!(app.artwork.is_none(), "artwork takes precedence over Reading");
        assert!(!app.hud.on, "HUD uses a different composer");
        assert_eq!(appearance::chat_size(13.0), 13.0, "100% chat scale");
        assert_eq!(appearance::font(), appearance::UI_FONT, "bundled Mona Sans");
        app
    }

    fn desktop_renderer() -> iced::Renderer {
        crate::screens::register_desktop_fonts();
        iced::futures::executor::block_on(<iced::Renderer as Headless>::new(
            appearance::UI_FONT,
            16.into(),
            Some("tiny-skia"),
        ))
        .expect("real tiny-skia headless renderer")
    }

    fn pane_size(width: f32) -> Size {
        Size::new(width, PANE_HEIGHT)
    }

    fn build_chat<'a>(
        app: &'a Mercury,
        width: f32,
        cache: Cache,
        renderer: &mut iced::Renderer,
    ) -> ChatUi<'a> {
        // Use the real chat route: Reading centering, siblings, and padding all participate.
        UserInterface::build(app.chat(), pane_size(width), cache, renderer)
    }

    #[derive(Default)]
    struct ComposerProbe {
        bounds: Option<Rectangle>,
        focused: bool,
    }

    impl Operation for ComposerProbe {
        fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
            operate(self);
        }

        fn focusable(&mut self, id: Option<&Id>, bounds: Rectangle, state: &mut dyn Focusable) {
            if id == Some(&Id::new(COMPOSER_ID)) {
                assert!(self.bounds.replace(bounds).is_none(), "duplicate COMPOSER_ID");
                self.focused = state.is_focused();
            }
        }
    }

    #[derive(Clone, Copy, Debug)]
    struct EditorSnapshot {
        bounds: Rectangle,
        focused: bool,
    }

    fn editor_snapshot(ui: &mut ChatUi<'_>, renderer: &iced::Renderer) -> EditorSnapshot {
        let mut probe = ComposerProbe::default();
        ui.operate(renderer, &mut probe);
        EditorSnapshot {
            bounds: probe.bounds.expect("exactly one native Reading editor"),
            focused: probe.focused,
        }
    }

    fn focus_editor(ui: &mut ChatUi<'_>, renderer: &iced::Renderer) {
        ui.operate(renderer, &mut focusable::focus(Id::new(COMPOSER_ID)));
        assert!(editor_snapshot(ui, renderer).focused, "focus precondition");
    }

    fn assert_inside(bounds: Rectangle, size: Size, context: &str) {
        for value in [bounds.x, bounds.y, bounds.width, bounds.height] {
            assert!(value.is_finite(), "{context}: nonfinite {bounds:?}");
        }
        assert!(bounds.width > 0.0, "{context}: zero width {bounds:?}");
        assert!(bounds.height > 0.0, "{context}: zero height {bounds:?}");
        assert!(bounds.x >= 0.0, "{context}: left of pane {bounds:?}");
        assert!(bounds.y >= 0.0, "{context}: above pane {bounds:?}");
        assert!(
            bounds.x + bounds.width <= size.width,
            "{context}: right of {size:?}: {bounds:?}"
        );
        assert!(
            bounds.y + bounds.height <= size.height,
            "{context}: below {size:?}: {bounds:?}"
        );
    }

    fn assert_height(bounds: Rectangle, lower: f32, upper: f32, context: &str) {
        assert!(
            (lower..=upper).contains(&bounds.height),
            "{context}: expected outer editor height in [{lower}, {upper}], got {bounds:?}"
        );
    }

    fn cached_layout(
        app: &Mercury,
        width: f32,
        cache: Cache,
        renderer: &mut iced::Renderer,
    ) -> (EditorSnapshot, Cache) {
        let mut ui = build_chat(app, width, cache, renderer);
        let snapshot = editor_snapshot(&mut ui, renderer);
        assert_inside(snapshot.bounds, pane_size(width), "Reading editor");
        (snapshot, ui.into_cache())
    }

    fn edit(app: &mut Mercury, action: text_editor::Action) {
        let _ = app.update(Message::Edit(action));
    }

    fn paste(app: &mut Mercury, text: &str) {
        edit(
            app,
            text_editor::Action::Edit(text_editor::Edit::Paste(std::sync::Arc::new(
                text.to_owned(),
            ))),
        );
    }

    fn replace_draft(app: &mut Mercury, text: &str) {
        let _ = app.update(Message::ComposerSelectAll);
        paste(app, text);
        assert_eq!(app.composer.text(), text, "real edit must install the fixture");
    }

    fn hard_line_draft() -> String {
        (1..=40)
            .map(|line| format!("line {line:02}: keep this draft"))
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn capped_prose() -> String {
        "The garden needs water and the morning light reaches every leaf. ".repeat(80)
    }

    fn ui_messages(
        ui: &mut ChatUi<'_>,
        renderer: &mut iced::Renderer,
        events: &[Event],
        cursor: mouse::Cursor,
    ) -> Vec<Message> {
        let mut messages = Vec::new();
        let _ = ui.update(events, cursor, renderer, &mut clipboard::Null, &mut messages);
        messages
    }

    fn wheel_messages(
        ui: &mut ChatUi<'_>,
        renderer: &mut iced::Renderer,
        position: iced::Point,
    ) -> Vec<Message> {
        ui_messages(
            ui,
            renderer,
            &[Event::Mouse(mouse::Event::WheelScrolled {
                delta: mouse::ScrollDelta::Lines { x: 0.0, y: 1.0 },
            })],
            mouse::Cursor::Available(position),
        )
    }

    fn scroll_capped_draft(
        app: &mut Mercury,
        width: f32,
        cache: Cache,
        renderer: &mut iced::Renderer,
    ) -> Cache {
        let before = app.composer.text();
        let mut ui = build_chat(app, width, cache, renderer);
        let editor = editor_snapshot(&mut ui, renderer);
        assert_height(editor.bounds, 149.0, 151.0, "before native wheel");
        let outside = iced::Point::new(1.0, 1.0);
        assert!(!editor.bounds.contains(outside), "outside-wheel precondition");
        let outside_messages = wheel_messages(&mut ui, renderer, outside);
        assert!(outside_messages.is_empty(), "outside editor: {outside_messages:?}");
        // The real Paste leaves the caret at DocumentEnd; wheel upward into the document.
        let messages = wheel_messages(&mut ui, renderer, editor.bounds.center());
        assert!(
            matches!(
                messages.as_slice(),
                [Message::Edit(text_editor::Action::Scroll { lines })] if *lines < 0
            ),
            "hovered wheel must reach the native editor: {messages:?}"
        );
        let cache = ui.into_cache();
        for message in messages {
            let _ = app.update(message);
        }
        assert_eq!(app.composer.text(), before, "scroll must not edit the draft");
        let (after, cache) = cached_layout(app, width, cache, renderer);
        assert_height(after.bounds, 149.0, 151.0, "after native wheel");
        // This asserts the real internal scroll action, not pixel displacement/caret visibility.
        cache
    }

    #[test]
    fn reading_composer_empty_and_single_line_stay_compact_at_100_percent() {
        isolated_ui_test(|| {
            let mut app = reading_app();
            let mut renderer = desktop_renderer();
            for width in [NARROW, WIDE] {
                let mut cache = Cache::new();
                for draft in ["", "short"] {
                    replace_draft(&mut app, draft);
                    assert_eq!(app.composer.line_count(), 1, "single hard-line precondition");
                    let (editor, next) = cached_layout(&app, width, cache, &mut renderer);
                    cache = next;
                    assert_height(editor.bounds, 25.0, 27.0, "empty/single at 100%");
                }
            }
        });
    }

    #[test]
    fn reading_composer_grows_for_explicit_multiline() {
        isolated_ui_test(|| {
            let mut app = reading_app();
            let mut renderer = desktop_renderer();
            replace_draft(&mut app, "a\nb");
            assert_eq!(app.composer.line_count(), 2, "two hard-line precondition");
            let (two, cache) = cached_layout(&app, WIDE, Cache::new(), &mut renderer);
            assert_height(two.bounds, 43.0, 45.0, "two rendered lines");
            replace_draft(&mut app, "a\nb\nc");
            assert_eq!(app.composer.line_count(), 3, "three hard-line precondition");
            let (three, _) = cached_layout(&app, WIDE, cache, &mut renderer);
            assert_height(three.bounds, 61.0, 63.0, "three rendered lines");
            assert!(three.bounds.height > two.bounds.height, "multiline must grow");
        });
    }

    #[test]
    fn reading_composer_wraps_ordinary_prose_at_the_real_available_width() {
        isolated_ui_test(|| {
            let mut app = reading_app();
            let mut renderer = desktop_renderer();
            replace_draft(&mut app, WRAPPING_DRAFT);
            assert!(!WRAPPING_DRAFT.contains('\n'), "soft-wrap fixture");
            assert_eq!(app.composer.line_count(), 1, "hard-line count cannot explain growth");
            let (wide, cache) = cached_layout(&app, WIDE, Cache::new(), &mut renderer);
            assert_height(wide.bounds, 25.0, 27.0, "wide prose fits on one line");
            let (narrow, _) = cached_layout(&app, NARROW, cache, &mut renderer);
            assert!(narrow.bounds.width < wide.bounds.width, "actual field width must change");
            assert_height(narrow.bounds, 43.0, 150.0, "narrow prose must wrap");
            assert!(narrow.bounds.height > wide.bounds.height, "wrapping must increase height");
            assert_eq!(app.composer.text(), WRAPPING_DRAFT, "layout is not an edit");
            assert_eq!(app.composer.line_count(), 1);
        });
    }

    #[test]
    fn reading_composer_caps_hard_lines_and_no_newline_prose_with_native_scroll() {
        isolated_ui_test(|| {
            let mut app = reading_app();
            let mut renderer = desktop_renderer();
            for width in [NARROW, WIDE] {
                let mut cache = Cache::new();
                for (draft, hard_lines) in [(hard_line_draft(), 40), (capped_prose(), 1)] {
                    replace_draft(&mut app, &draft);
                    assert_eq!(app.composer.line_count(), hard_lines, "cap fixture hard lines");
                    assert!(!draft.ends_with('\n'), "no accidental trailing empty line");
                    let (editor, next) = cached_layout(&app, width, cache, &mut renderer);
                    cache = next;
                    assert_height(editor.bounds, 149.0, 151.0, "150px outer cap at 100%");
                    paste(&mut app, " more ordinary words");
                    assert_eq!(app.composer.text(), format!("{draft} more ordinary words"));
                    let (longer, next) = cached_layout(&app, width, cache, &mut renderer);
                    assert_height(longer.bounds, 149.0, 151.0, "further edits stay capped");
                    cache = scroll_capped_draft(&mut app, width, next, &mut renderer);
                }
            }
        });
    }

    #[test]
    fn reading_composer_cap_does_not_depend_on_initial_scroll_or_caret() {
        isolated_ui_test(|| {
            let mut app = reading_app();
            let mut renderer = desktop_renderer();
            for width in [NARROW, WIDE] {
                for draft in [hard_line_draft(), capped_prose()] {
                    replace_draft(&mut app, &draft);
                    let mut cache = Cache::new();
                    for action in [
                        text_editor::Action::Move(text_editor::Motion::DocumentEnd),
                        text_editor::Action::Scroll { lines: -12 },
                        text_editor::Action::Move(text_editor::Motion::DocumentStart),
                        text_editor::Action::Scroll { lines: 4 },
                    ] {
                        edit(&mut app, action);
                        let selection = app.composer.selection();
                        let (editor, next) = cached_layout(&app, width, cache, &mut renderer);
                        cache = next;
                        assert_height(editor.bounds, 149.0, 151.0, "scroll-independent outer cap");
                        assert_eq!(app.composer.text(), draft, "measurement must not edit");
                        assert_eq!(app.composer.selection(), selection, "measurement must not select");
                    }
                }
            }
        });
    }

    fn assert_focused_frame(
        app: &Mercury,
        width: f32,
        cache: Cache,
        renderer: &mut iced::Renderer,
        expected: (f32, f32),
        context: &str,
    ) -> Cache {
        let (editor, cache) = cached_layout(app, width, cache, renderer);
        assert!(editor.focused, "{context}: cached tree must retain editor focus");
        assert_height(editor.bounds, expected.0, expected.1, context);
        cache
    }

    #[test]
    fn reading_composer_shrinks_after_backspace_replacement_delete_and_clear_in_cached_tree() {
        isolated_ui_test(|| {
            let mut app = reading_app();
            let mut renderer = desktop_renderer();
            replace_draft(&mut app, "a\nb");
            let mut ui = build_chat(&app, NARROW, Cache::new(), &mut renderer);
            focus_editor(&mut ui, &renderer);
            assert_height(
                editor_snapshot(&mut ui, &renderer).bounds,
                43.0,
                45.0,
                "grown precondition",
            );
            let cache = ui.into_cache();

            edit(
                &mut app,
                text_editor::Action::Move(text_editor::Motion::DocumentEnd),
            );
            edit(
                &mut app,
                text_editor::Action::Edit(text_editor::Edit::Backspace),
            );
            edit(
                &mut app,
                text_editor::Action::Edit(text_editor::Edit::Backspace),
            );
            assert_eq!(
                app.composer.text(),
                "a",
                "real Backspace must remove b and the newline"
            );
            let cache = assert_focused_frame(
                &app,
                NARROW,
                cache,
                &mut renderer,
                (25.0, 27.0),
                "backspace shrink",
            );

            replace_draft(&mut app, &capped_prose());
            let cache = assert_focused_frame(
                &app,
                NARROW,
                cache,
                &mut renderer,
                (149.0, 151.0),
                "wrapped growth",
            );
            replace_draft(&mut app, "short");
            let cache = assert_focused_frame(
                &app,
                NARROW,
                cache,
                &mut renderer,
                (25.0, 27.0),
                "replacement shrink",
            );

            replace_draft(&mut app, &hard_line_draft());
            let cache = assert_focused_frame(
                &app,
                NARROW,
                cache,
                &mut renderer,
                (149.0, 151.0),
                "hard-line growth",
            );
            let _ = app.update(Message::ComposerSelectAll);
            assert_eq!(
                app.composer.selection(),
                Some(hard_line_draft()),
                "delete-selection precondition"
            );
            edit(
                &mut app,
                text_editor::Action::Edit(text_editor::Edit::Delete),
            );
            assert_eq!(app.composer.text(), "", "selected Delete must empty the draft");
            assert!(app.composer.is_empty());
            let cache = assert_focused_frame(
                &app,
                NARROW,
                cache,
                &mut renderer,
                (25.0, 27.0),
                "selected delete shrink",
            );

            replace_draft(&mut app, &capped_prose());
            let cache = assert_focused_frame(
                &app,
                NARROW,
                cache,
                &mut renderer,
                (149.0, 151.0),
                "regrown before clear",
            );
            // Submission/new-chat paths replace Content. The retained widget cache must still shrink.
            app.composer = text_editor::Content::new();
            assert_eq!(app.composer.text(), "");
            assert!(app.composer.is_empty());
            let _ = assert_focused_frame(
                &app,
                NARROW,
                cache,
                &mut renderer,
                (25.0, 27.0),
                "Content clear shrink",
            );
        });
    }

    #[test]
    fn reading_composer_same_ui_relayout_narrow_wide_narrow_keeps_focus_and_reflows() {
        isolated_ui_test(|| {
            let mut app = reading_app();
            let mut renderer = desktop_renderer();
            replace_draft(&mut app, WRAPPING_DRAFT);
            assert_eq!(app.composer.line_count(), 1, "only display wrapping can grow this draft");
            let mut ui = build_chat(&app, NARROW, Cache::new(), &mut renderer);
            focus_editor(&mut ui, &renderer);
            let first = editor_snapshot(&mut ui, &renderer);
            assert_inside(first.bounds, pane_size(NARROW), "first narrow layout");
            assert_height(first.bounds, 43.0, 150.0, "first narrow layout");
            assert!(first.focused);

            // No Content change or Cache::new between these width-only relayouts.
            let mut ui = ui.relayout(pane_size(WIDE), &mut renderer);
            let wide = editor_snapshot(&mut ui, &renderer);
            assert_inside(wide.bounds, pane_size(WIDE), "wide relayout");
            assert!(wide.bounds.width > first.bounds.width, "editor must receive wider limits");
            assert_height(wide.bounds, 25.0, 27.0, "wide relayout must shrink");
            assert!(wide.bounds.height < first.bounds.height);
            assert!(wide.focused, "width growth must retain focus");
            assert_eq!(app.composer.text(), WRAPPING_DRAFT);
            assert_eq!(app.composer.line_count(), 1);

            let mut ui = ui.relayout(pane_size(NARROW), &mut renderer);
            let again = editor_snapshot(&mut ui, &renderer);
            assert_inside(again.bounds, pane_size(NARROW), "second narrow relayout");
            assert_height(again.bounds, 43.0, 150.0, "narrowing must regrow without an edit");
            assert!(again.bounds.height > wide.bounds.height);
            assert!((again.bounds.width - first.bounds.width).abs() <= 1.0, "same narrow width");
            assert!((again.bounds.height - first.bounds.height).abs() <= 1.0, "same narrow wrapping");
            assert!(again.focused, "width reduction must retain focus");
            drop(ui);
            assert_eq!(app.composer.text(), WRAPPING_DRAFT, "relayout must not alter text");
            assert_eq!(app.composer.line_count(), 1);
        });
    }

    #[derive(Default)]
    struct TextBounds(Vec<(String, Rectangle)>);

    impl Operation for TextBounds {
        fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
            operate(self);
        }

        fn text(&mut self, _: Option<&Id>, bounds: Rectangle, text: &str) {
            self.0.push((text.to_owned(), bounds));
        }
    }

    impl TextBounds {
        fn unique_bounds(&self, label: &str) -> Rectangle {
            let mut matches = self.0.iter().filter(|(text, _)| text == label);
            let bounds = matches
                .next()
                .unwrap_or_else(|| panic!("missing visible {label}"))
                .1;
            assert!(matches.next().is_none(), "duplicate visible label {label}");
            bounds
        }
    }

    fn assert_menu_anchor(ui: &mut ChatUi<'_>, width: f32, renderer: &iced::Renderer) {
        let mut texts = TextBounds::default();
        ui.operate(renderer, &mut texts);
        let plus = texts.unique_bounds("\u{ea60}");
        let attach = texts.unique_bounds("Attach file…");
        assert!(
            (attach.x - plus.x).abs() < 40.0,
            "Reading menu must follow +, not viewport left: {attach:?}, {plus:?}"
        );
        let last = texts.unique_bounds("Skills & Tools");
        assert!(last.y + last.height < plus.y, "Reading menu must stay above +");
        assert_inside(plus, pane_size(width), "attachment +");
        for label in ["Attach file…", "Folders", "Files", "Skills & Tools"] {
            assert_inside(texts.unique_bounds(label), pane_size(width), label);
        }
    }

    fn attach_menu_cycle(
        app: &mut Mercury,
        width: f32,
        mut cache: Cache,
        renderer: &mut iced::Renderer,
        expected: (f32, f32),
    ) -> Cache {
        assert!(!app.attach_menu, "each cycle starts closed");
        let selected = app.composer.text();
        assert!(!selected.is_empty(), "selection-preservation fixture");
        let _ = app.update(Message::ComposerSelectAll);
        assert_eq!(app.composer.selection().as_deref(), Some(selected.as_str()));
        for expected_open in [true, false] {
            let _ = app.update(Message::ToggleAttach);
            assert_eq!(app.attach_menu, expected_open);
            let mut ui = build_chat(app, width, cache, renderer);
            let editor = editor_snapshot(&mut ui, renderer);
            assert!(editor.focused, "opening/closing + must retain cached editor focus");
            assert_inside(editor.bounds, pane_size(width), "menu-cycle editor");
            assert_height(editor.bounds, expected.0, expected.1, "menu-cycle editor");
            if expected_open {
                assert_menu_anchor(&mut ui, width, renderer);
            }
            cache = ui.into_cache();
            assert_eq!(app.composer.text(), selected, "menu must preserve the exact draft");
            assert_eq!(
                app.composer.selection().as_deref(),
                Some(selected.as_str()),
                "menu selection"
            );
        }
        cache
    }

    fn composer_tools_cycle(
        app: &mut Mercury,
        width: f32,
        mut cache: Cache,
        renderer: &mut iced::Renderer,
        expected: (f32, f32),
    ) -> Cache {
        assert!(!app.composer_tools, "each tools cycle starts closed");
        let selected = app.composer.text();
        assert_eq!(
            app.composer.selection().as_deref(),
            Some(selected.as_str()),
            "selected tools precondition"
        );
        for expected_open in [true, false] {
            let _ = app.update(Message::Reading(ReadingAction::ComposerTools));
            assert_eq!(app.composer_tools, expected_open);
            cache = assert_focused_frame(
                app,
                width,
                cache,
                renderer,
                expected,
                "Reading tools toggle",
            );
            assert_eq!(app.composer.text(), selected, "tools must preserve the exact draft");
            assert_eq!(
                app.composer.selection().as_deref(),
                Some(selected.as_str()),
                "tools selection"
            );
        }
        cache
    }

    #[test]
    fn reading_composer_growth_and_shrink_preserve_menu_anchor_focus_and_selection() {
        isolated_ui_test(|| {
            let mut app = reading_app();
            let mut renderer = desktop_renderer();
            assert_eq!(
                tr("Attach file…"),
                "Attach file…",
                "English isolated-profile menu labels"
            );
            let capped = hard_line_draft();
            for populated in [false, true] {
                crate::screens::populate_sample_history(&mut app, usize::from(populated));
                assert_eq!(app.history.turns.len(), usize::from(populated));
                for (width, wrapped_height) in [
                    (420.0, (43.0, 150.0)),
                    (780.0, (25.0, 27.0)),
                    (1220.0, (25.0, 27.0)),
                ] {
                    replace_draft(&mut app, "short");
                    let mut ui = build_chat(&app, width, Cache::new(), &mut renderer);
                    focus_editor(&mut ui, &renderer);
                    let mut cache = ui.into_cache();
                    for (draft, expected) in [
                        ("short", (25.0, 27.0)),
                        (WRAPPING_DRAFT, wrapped_height),
                        (capped.as_str(), (149.0, 151.0)),
                        ("short", (25.0, 27.0)),
                    ] {
                        replace_draft(&mut app, draft);
                        cache = assert_focused_frame(
                            &app,
                            width,
                            cache,
                            &mut renderer,
                            expected,
                            "menu growth/shrink",
                        );
                        cache = attach_menu_cycle(&mut app, width, cache, &mut renderer, expected);
                        cache = composer_tools_cycle(&mut app, width, cache, &mut renderer, expected);
                    }
                }
            }
        });
    }
}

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
