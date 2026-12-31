//! Native composer geometry consumes only captured Iced data.
use iced::{Element, Event, Font, Length, Rectangle, Renderer, Size, Theme, widget::{TextEditor, text_editor}};
use iced::advanced::{Clipboard, Layout, Shell, Widget, layout, mouse, renderer, text,
    text::{Paragraph as _, highlighter::PlainText}, widget::{Operation, Tree, tree}};

pub(super) fn editor<'a, M: Clone + 'a>(
    editor: TextEditor<'a, PlainText, M>,
    reading: bool,
    lines: usize,
    (row_height, cap): (f32, f32),
) -> TextEditor<'a, PlainText, M> {
    if reading {
        // The measured wrapper supplies a finite viewport. Shrink would instead
        // measure only the editor's currently scrolled visible runs.
        editor.height(Length::Fill)
    } else {
        let height = (lines.clamp(1, 7) as f32 * row_height + 8.0).clamp(26.0, cap);
        editor.height(height)
    }
}

pub(super) fn measured<'a, M: Clone + 'a>(
    field: Element<'a, M>,
    reading: bool,
    content: &'a text_editor::Content,
    font: Font,
    (size, row_height, cap): (f32, f32, f32),
) -> Element<'a, M> {
    if !reading { return field; }
    Element::new(Measured { field, content, font, size, row_height, cap })
}

struct Measured<'a, M> {
    field: Element<'a, M>,
    content: &'a text_editor::Content,
    font: Font,
    size: f32,
    row_height: f32,
    cap: f32,
}

impl<M> Measured<'_, M> {
    fn height(&self, width: f32) -> f32 {
        type Paragraph = <Renderer as text::Renderer>::Paragraph;
        let limit = (self.cap - 8.0).max(0.0);
        let mut height = 0.0;
        // Shape from document start, independently of caret/scroll position.
        // Stop after the capped prefix; do not copy or mutate the live Content.
        for line in self.content.lines() {
            let paragraph = Paragraph::with_text(text::Text {
                content: line.text.as_ref(),
                bounds: Size::new((width - 6.0).max(0.0), (limit - height).max(0.0) + self.size * 1.38),
                size: self.size.into(), line_height: 1.38.into(), font: self.font,
                align_x: text::Alignment::Default, align_y: iced::alignment::Vertical::Top,
                shaping: text::Shaping::Advanced, wrapping: text::Wrapping::Word,
            });
            height += paragraph.min_bounds().height;
            if height >= limit { break; }
        }
        height.max(self.row_height.max(18.0)).min(limit) + 8.0
    }
}

// Forward the native field's tree verbatim: no extra editor, state, ID or slot.
impl<M: Clone> Widget<M, Theme, Renderer> for Measured<'_, M> {
    fn tag(&self) -> tree::Tag { self.field.as_widget().tag() }
    fn state(&self) -> tree::State { self.field.as_widget().state() }
    fn children(&self) -> Vec<Tree> { self.field.as_widget().children() }
    fn diff(&self, tree: &mut Tree) { self.field.as_widget().diff(tree); }
    fn size(&self) -> Size<Length> {
        Size { height: Length::Shrink, ..self.field.as_widget().size() }
    }
    fn layout(&mut self, tree: &mut Tree, renderer: &Renderer, limits: &layout::Limits) -> layout::Node {
        let height = self.height(limits.max().width).min(limits.max().height);
        self.field.as_widget_mut().layout(tree, renderer, &limits.height(height))
    }
    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &Renderer, operation: &mut dyn Operation) {
        self.field.as_widget_mut().operate(tree, layout, renderer, operation);
    }
    fn update(&mut self, tree: &mut Tree, event: &Event, layout: Layout<'_>, cursor: mouse::Cursor,
        renderer: &Renderer, clipboard: &mut dyn Clipboard, shell: &mut Shell<'_, M>, viewport: &Rectangle) {
        self.field.as_widget_mut().update(tree, event, layout, cursor, renderer, clipboard, shell, viewport);
    }
    fn mouse_interaction(&self, tree: &Tree, layout: Layout<'_>, cursor: mouse::Cursor,
        viewport: &Rectangle, renderer: &Renderer) -> mouse::Interaction {
        self.field.as_widget().mouse_interaction(tree, layout, cursor, viewport, renderer)
    }
    fn draw(&self, tree: &Tree, renderer: &mut Renderer, theme: &Theme, style: &renderer::Style,
        layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle) {
        self.field.as_widget().draw(tree, renderer, theme, style, layout, cursor, viewport);
    }
}
