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
