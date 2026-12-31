//! Native composer geometry takes scaled numbers, not application state or modules.
use iced::{Length, advanced::text::highlighter::PlainText, widget::TextEditor};

pub(super) fn editor<'a, M: Clone + 'a>(
    editor: TextEditor<'a, PlainText, M>,
    reading: bool,
    lines: usize,
    (row_height, cap): (f32, f32),
) -> TextEditor<'a, PlainText, M> {
    // Iced's Shrink path adds the existing 8px padding after its min/max.
    // Native shaping sees the allocated width; hard-line counts cannot see wraps.
    if reading {
        editor.height(Length::Shrink).min_height(row_height.max(18.0)).max_height(cap - 8.0)
    } else {
        let height = (lines.clamp(1, 7) as f32 * row_height + 8.0).clamp(26.0, cap);
        editor.height(height)
    }
}
