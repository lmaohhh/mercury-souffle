//! Keep candidate editing inside the IME, with a direct-input fallback on KWin.
use iced::advanced::{
    Clipboard, Layout, Shell, Widget, layout, mouse, renderer,
    text::highlighter::PlainText,
    widget::{Operation, Tree, tree},
};
use iced::{Element, Event, Length, Rectangle, Renderer, Size, Theme, widget::TextEditor};

mod reading;
pub(super) use reading::Presentation as ReadingPresentation;

type Editor<'a, M> = TextEditor<'a, PlainText, M>;

fn plasma_wayland() -> bool {
    cfg!(target_os = "linux")
        && (std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty())
            || std::env::var_os("WAYLAND_SOCKET").is_some_and(|v| !v.is_empty()))
        && std::env::var("XDG_CURRENT_DESKTOP")
            .unwrap_or_default()
            .split(':')
            .any(|name| name.eq_ignore_ascii_case("KDE"))
}

fn direct_input(
    plasma: bool,
    preference: Option<&str>,
    configured_ime: impl FnOnce() -> bool,
) -> bool {
    plasma
        && match preference {
            Some("0") => true,
            Some("1") => false,
            _ => !configured_ime(),
        }
}

fn configured_ime() -> bool {
    let explicit_module = ["GTK_IM_MODULE", "QT_IM_MODULE", "XMODIFIERS"]
        .iter()
        .filter_map(std::env::var_os)
        .any(|value| {
            !matches!(
                value.to_string_lossy().trim_start_matches("@im="),
                "" | "none" | "simple" | "wayland"
            )
        });
    if explicit_module {
        return true;
    }
    // KWin can start a native input method without setting any toolkit variables.
    let configuration = std::process::Command::new("kreadconfig6")
        .args([
            "--file",
            "kwinrc",
            "--group",
            "Wayland",
            "--key",
            "InputMethod",
        ])
        .output();
    // Keep native composition if the desktop settings cannot be read.
    !configuration
        .is_ok_and(|output| output.status.success() && output.stdout.trim_ascii().is_empty())
}

fn composer_direct_input() -> bool {
    static DIRECT: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| {
        direct_input(
            plasma_wayland(),
            mercury_engine::environment::var("MERCURY_WAYLAND_IME")
                .ok()
                .flatten()
                .as_deref(),
            configured_ime,
        )
    });
    *DIRECT
}

pub(super) fn composer_input<'a, M: Clone + 'a>(editor: Editor<'a, M>) -> Element<'a, M> {
    guarded(editor, composer_direct_input(), None)
}

pub(super) fn presented_composer_input<'a, M: Clone + 'a>(
    editor: Editor<'a, M>, presentation: Option<ReadingPresentation>,
) -> Element<'a, M> {
    Element::new(Input {
        field: editor.into(), direct: composer_direct_input(), dismiss: None,
        reading: presentation,
    })
}

pub(super) fn terminal_input<'a, M: Clone + 'a>(editor: Editor<'a, M>) -> Element<'a, M> {
    guarded(editor, false, None)
}

pub(super) fn dismissible_input<'a, M: Clone + 'a>(
    field: iced::widget::TextInput<'a, M>,
    dismiss: M,
) -> Element<'a, M> {
    guarded(field, false, Some(dismiss))
}

fn guarded<'a, M: Clone + 'a>(
    field: impl Into<Element<'a, M>>,
    direct: bool,
    dismiss: Option<M>,
) -> Element<'a, M> {
    Element::new(Input {
        field: field.into(),
        direct,
        dismiss,
        reading: None,
    })
}

struct Input<'a, M> {
    field: Element<'a, M>,
    direct: bool,
    dismiss: Option<M>,
    reading: Option<ReadingPresentation>,
}

struct Composing {
    active: bool,
    window_focused: bool,
    reading: reading::Composition,
}

impl Default for Composing {
    fn default() -> Self {
        Self { active: false, window_focused: true, reading: Default::default() }
    }
}

impl Composing {
    fn clear(&mut self) {
        self.active = false;
        self.reading.clear();
    }

    fn track(&mut self, event: &Event, focused: bool, reading: bool) {
        use iced::advanced::input_method::Event as Ime;
        match event {
            Event::Window(iced::window::Event::Unfocused) => {
                self.window_focused = false;
                self.clear();
            }
            Event::Window(iced::window::Event::Focused) => self.window_focused = true,
            Event::InputMethod(Ime::Preedit(value, range)) => {
                self.active = !value.is_empty() && focused && (!reading || self.window_focused);
                if reading && self.active { self.reading.set(value, range); }
                else { self.reading.clear(); }
            }
            Event::InputMethod(_) => self.clear(),
            _ => {}
        }
    }
}

impl<M: Clone> Widget<M, Theme, Renderer> for Input<'_, M> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<Composing>()
    }
    fn state(&self) -> tree::State {
        tree::State::new(Composing::default())
    }
    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.field)]
    }
    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.field));
    }
    fn size(&self) -> Size<Length> {
        self.field.as_widget().size()
    }
    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        self.field
            .as_widget_mut()
            .layout(&mut tree.children[0], renderer, limits)
    }
    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        operation: &mut dyn Operation,
    ) {
        self.field
            .as_widget_mut()
            .operate(&mut tree.children[0], layout, renderer, operation);
        if self.reading.is_some() && !focused(&tree.children[0]) {
            tree.state.downcast_mut::<Composing>().clear();
        }
    }
    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, M>,
        viewport: &Rectangle,
    ) {
        use iced::keyboard::{Event::KeyPressed, Key, key::Named};
        let child = &mut tree.children[0];
        // Iced calls submit and editor key bindings even during preedit. The OS already
        // received these keystrokes. Only the commit belongs in the draft or PTY.
        let state = tree.state.downcast_mut::<Composing>();
        if !self.direct {
            state.track(event, focused(child), self.reading.is_some());
            match event {
                Event::Keyboard(KeyPressed { .. }) if state.active && focused(child) => {
                    shell.capture_event();
                    return;
                }
                Event::Keyboard(KeyPressed {
                    key: Key::Named(Named::Escape),
                    ..
                }) => {
                    if let Some(message) = &self.dismiss {
                        shell.publish(message.clone());
                        shell.capture_event();
                        return;
                    }
                }
                _ => {}
            }
        }
        let previously_enabled = shell.input_method().is_enabled();
        if self.reading.is_some() && !self.direct {
            // Do not replace a different field's IME contribution in the shared Shell.
            let mut messages = Vec::new();
            let mut local = Shell::new(&mut messages);
            self.field.as_widget_mut().update(
                child, event, layout, cursor, renderer, clipboard, &mut local, viewport,
            );
            state.reading.capture(local.input_method_mut());
            shell.merge(local, std::convert::identity);
        } else {
            self.field.as_widget_mut().update(
                child, event, layout, cursor, renderer, clipboard, shell, viewport,
            );
        }
        if !focused(child) { state.clear(); }
        if self.direct && !previously_enabled {
            *shell.input_method_mut() = iced::advanced::InputMethod::Disabled;
        }
    }
    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &Renderer,
    ) -> mouse::Interaction {
        self.field.as_widget().mouse_interaction(
            &tree.children[0],
            layout,
            cursor,
            viewport,
            renderer,
        )
    }
    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_ref::<Composing>();
        let presentation = self.reading.filter(|_| !self.direct && focused(&tree.children[0]));
        let composing_empty = presentation.is_some_and(|paint| paint.empty && state.reading.is_active());
        if !composing_empty {
            self.field.as_widget().draw(
                &tree.children[0], renderer, theme, style, layout, cursor, viewport,
            );
        }
        if let Some(paint) = presentation {
            state.reading.draw(renderer, paint, layout.bounds(), viewport);
        }
    }
}

fn focused(tree: &Tree) -> bool {
    use iced::widget::{text_editor, text_input};
    type Field = text_input::State<<Renderer as iced::advanced::text::Renderer>::Paragraph>;
    if tree.tag == tree::Tag::of::<Field>() {
        tree.state.downcast_ref::<Field>().is_focused()
    } else {
        tree.state
            .downcast_ref::<text_editor::State<PlainText>>()
            .is_focused()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plasma_uses_direct_keys_without_a_configured_ime_and_honors_overrides() {
        assert!(direct_input(true, None, || false));
        assert!(!direct_input(true, None, || true));
        assert!(!direct_input(true, Some("1"), || false));
        assert!(direct_input(true, Some("0"), || true));
        assert!(!direct_input(false, Some("0"), || false));
    }

    #[tokio::test]
    async fn pinyin_candidates_do_not_submit_dismiss_or_edit_until_commit() {
        use iced::advanced::{
            clipboard, input_method::Event as Ime, renderer::Headless, widget::operation::focusable,
        };
        use iced::keyboard::{
            self, Key,
            key::{Named, NativeCode, Physical},
        };
        use iced::widget::{text_editor, text_input};
        use iced_runtime::{
            UserInterface,
            user_interface::{Cache, State},
        };

        #[derive(Clone, Debug)]
        enum Message {
            Edit(text_editor::Action),
            Text(String),
            Submit,
            Dismiss,
        }
        let mut renderer =
            Renderer::new(iced::Font::default(), iced::Pixels(14.0), Some("tiny-skia"))
                .await
                .unwrap();
        let key = |name| {
            Event::Keyboard(keyboard::Event::KeyPressed {
                key: Key::Named(name),
                modified_key: Key::Named(name),
                physical_key: Physical::Unidentified(NativeCode::Unidentified),
                location: keyboard::Location::Standard,
                modifiers: keyboard::Modifiers::empty(),
                text: None,
                repeat: false,
            })
        };
        let mut cache = Cache::new();
        for quick in [false, true] {
            let content = text_editor::Content::new();
            let field = if quick {
                dismissible_input(
                    text_input("", "")
                        .id("field")
                        .on_input(Message::Text)
                        .on_submit(Message::Submit),
                    Message::Dismiss,
                )
            } else {
                terminal_input(
                    text_editor(&content)
                        .id("field")
                        .on_action(Message::Edit)
                        .key_binding(|press| {
                            if press.key == Key::Named(Named::Enter) {
                                Some(text_editor::Binding::Custom(Message::Submit))
                            } else {
                                text_editor::Binding::from_key_press(press)
                            }
                        }),
                )
            };
            let mut ui = UserInterface::build(field, Size::new(300.0, 40.0), cache, &mut renderer);
            let mut messages = Vec::new();
            // Another field's composition must not block Enter when this one gains focus.
            let _ = ui.update(
                &[Event::InputMethod(Ime::Preedit("ni".into(), None))],
                mouse::Cursor::Unavailable,
                &mut renderer,
                &mut clipboard::Null,
                &mut messages,
            );
            ui.operate(
                &renderer,
                &mut focusable::focus(iced::advanced::widget::Id::new("field")),
            );
            let cursor = mouse::Cursor::Available(iced::Point::new(8.0, 8.0));
            let (state, _) = ui.update(
                &[
                    Event::Window(iced::window::Event::RedrawRequested(
                        iced::time::Instant::now(),
                    )),
                    key(Named::Enter),
                    Event::InputMethod(Ime::Opened),
                    Event::InputMethod(Ime::Preedit("zhong".into(), Some(0..5))),
                    key(Named::Escape),
                    Event::InputMethod(Ime::Preedit(String::new(), None)),
                    key(Named::Enter),
                ],
                cursor,
                &mut renderer,
                &mut clipboard::Null,
                &mut messages,
            );
            assert!(matches!(state, State::Updated {
                input_method, mouse_interaction: mouse::Interaction::Text, ..
            } if input_method.is_enabled()));
            ui.draw(
                &mut renderer,
                &Theme::Light,
                &renderer::Style::default(),
                cursor,
            );
            let pixels = renderer.screenshot(Size::new(300, 40), 1.0, iced::Color::BLACK);
            assert!(pixels.chunks_exact(4).any(|pixel| pixel[0] != 0));
            assert!(matches!(
                messages.as_slice(),
                [Message::Submit, Message::Submit]
            ));
            messages.clear();
            let _ = ui.update(
                &[
                    Event::InputMethod(Ime::Preedit("zhongwen".into(), Some(0..8))),
                    key(Named::ArrowDown),
                    key(Named::Backspace),
                    key(Named::Enter),
                    Event::InputMethod(Ime::Commit("中文".into())),
                    key(Named::Enter),
                ],
                mouse::Cursor::Unavailable,
                &mut renderer,
                &mut clipboard::Null,
                &mut messages,
            );
            if quick {
                assert!(
                    matches!(messages.as_slice(), [Message::Text(value), Message::Submit] if value == "中文"),
                    "{messages:?}"
                );
                messages.clear();
                let _ = ui.update(
                    &[
                        Event::InputMethod(Ime::Preedit("ni".into(), None)),
                        Event::Window(iced::window::Event::Unfocused),
                        Event::Window(iced::window::Event::Focused),
                        key(Named::Escape),
                    ],
                    mouse::Cursor::Unavailable,
                    &mut renderer,
                    &mut clipboard::Null,
                    &mut messages,
                );
                assert!(matches!(messages.as_slice(), [Message::Dismiss]));
            } else {
                assert!(
                    matches!(messages.as_slice(), [Message::Edit(text_editor::Action::Edit(text_editor::Edit::Paste(value))), Message::Submit] if value.as_str() == "中文"),
                    "{messages:?}"
                );
            }
            cache = ui.into_cache();
        }
    }

    #[tokio::test]
    async fn direct_editor_keeps_focus_and_delivers_backslash_and_backspace() {
        use iced::advanced::{clipboard, renderer::Headless, widget::operation::Focusable};
        use iced::keyboard::{
            self, Key,
            key::{Code, Named, Physical},
        };
        use iced::widget::text_editor::{self, Action, Edit};

        let renderer = Renderer::new(iced::Font::default(), iced::Pixels(14.0), Some("tiny-skia"))
            .await
            .unwrap();
        let content = text_editor::Content::new();
        let mut editor = guarded(
            iced::widget::text_editor(&content).on_action(|action| action),
            true,
            None,
        );
        let mut tree = Tree::new(editor.as_widget());
        tree.children[0]
            .state
            .downcast_mut::<text_editor::State<PlainText>>()
            .focus();
        let bounds = Rectangle::new(iced::Point::ORIGIN, Size::new(300.0, 40.0));
        let node = editor.as_widget_mut().layout(
            &mut tree,
            &renderer,
            &layout::Limits::new(Size::ZERO, bounds.size()),
        );
        let mut messages = Vec::new();
        let mut shell = Shell::new(&mut messages);
        let mut dispatch = |event, shell: &mut Shell<'_, Action>| {
            editor.as_widget_mut().update(
                &mut tree,
                &event,
                Layout::new(&node),
                mouse::Cursor::Unavailable,
                &renderer,
                &mut clipboard::Null,
                shell,
                &bounds,
            );
        };
        dispatch(
            Event::Window(iced::window::Event::RedrawRequested(
                iced::time::Instant::now(),
            )),
            &mut shell,
        );
        assert!(!shell.input_method().is_enabled());
        for (key, code, text) in [
            (
                Key::Character("\\".into()),
                Code::Backslash,
                Some("\\".into()),
            ),
            (Key::Named(Named::Backspace), Code::Backspace, None),
        ] {
            dispatch(
                Event::Keyboard(keyboard::Event::KeyPressed {
                    modified_key: key.clone(),
                    key,
                    physical_key: Physical::Code(code),
                    location: keyboard::Location::Standard,
                    modifiers: keyboard::Modifiers::empty(),
                    text,
                    repeat: false,
                }),
                &mut shell,
            );
        }
        assert!(matches!(
            messages.as_slice(),
            [
                Action::Edit(Edit::Insert('\\')),
                Action::Edit(Edit::Backspace)
            ]
        ));
        assert!(
            tree.children[0]
                .state
                .downcast_ref::<text_editor::State<PlainText>>()
                .is_focused()
        );
    }
}
