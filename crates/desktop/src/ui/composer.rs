//! Composer sizing and presentation consume captured inputs, not application state.
use crate::{appearance, wayland};
use iced::{Element, Length, advanced::text::highlighter::PlainText, widget::TextEditor};

pub(super) fn editor<'a, M: Clone + 'a>(
    editor: TextEditor<'a, PlainText, M>,
    reading: bool,
    lines: usize,
    paint: wayland::ReadingPresentation,
) -> Element<'a, M> {
    // Iced's Shrink path adds the existing 8px padding after its min/max.
    // Native shaping sees the allocated width; hard-line counts cannot see wraps.
    let editor = if reading {
        editor.height(Length::Shrink).min_height(appearance::chat_size(18.0).max(18.0))
            .max_height(appearance::chat_size(150.0) - 8.0)
    } else {
        let height = (lines.clamp(1, 7) as f32 * appearance::chat_size(18.0) + 8.0)
            .clamp(26.0, appearance::chat_size(150.0));
        editor.height(height)
    };
    if reading { wayland::reading_composer_input(editor, paint) }
    else { wayland::composer_input(editor) }
}
