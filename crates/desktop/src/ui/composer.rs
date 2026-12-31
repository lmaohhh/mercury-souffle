//! Composer editor construction; native widget identity and input policy stay shared.
use super::*;

impl Mercury {
    pub(super) fn composer_editor(&self, p: Palette) -> Element<'_, Message> {
        let bindings = self.shortcuts.bindings();
        let picking = self.picking_file();
        let slash_open = !slash::items(self).is_empty();
        let capturing_shortcut = self.shortcuts.is_capturing();
        let reading_composer = self.reading && !self.hud.on && self.artwork.is_none();
        let lines = self.composer.line_count().clamp(1, 7) as f32;
        let height = (lines * appearance::chat_size(18.0) + 8.0).clamp(26.0, appearance::chat_size(150.0));
        let editor = widget::text_editor(&self.composer).id(COMPOSER_ID).on_action(Message::Edit)
            .placeholder(composer_placeholder(self.current.as_ref().map(|c| c.id.as_str()), self.history.turns.is_empty())).font(appearance::font()).size(appearance::chat_size(13.0)).line_height(1.38).padding([4, 3])
            .key_binding(move |press| composer_binding(press, slash_open, capturing_shortcut, picking, &bindings)).style(move |_, _| text_editor::Style { background: Background::Color(Color::TRANSPARENT), border: Border::default(), placeholder: p.muted, value: p.foreground, selection: p.secondary });
        // Iced's Shrink path adds the existing 8px padding after its min/max.
        // Native shaping sees the actual remaining field width, unlike hard-line counts.
        let editor = if reading_composer {
            editor.height(Length::Shrink).min_height(appearance::chat_size(18.0).max(18.0))
                .max_height(appearance::chat_size(150.0) - 8.0)
        } else { editor.height(height) };
        let editor = if reading_composer {
            crate::wayland::reading_composer_input(editor, crate::wayland::ReadingPresentation {
                font: appearance::font(), size: appearance::chat_size(13.0), line_height: 1.38,
                foreground: p.foreground, background: p.card, empty: self.composer.is_empty(),
            })
        } else { crate::wayland::composer_input(editor) };
        mouse_area(editor).on_right_press(Message::ComposerMenu).into()
    }
}
