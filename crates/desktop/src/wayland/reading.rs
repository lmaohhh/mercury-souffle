//! Reading's on-the-spot IME paint. Transient text never enters the saved draft.
use iced::advanced::{input_method, renderer, text};
use iced::advanced::text::{Paragraph as _, Renderer as _};
use iced::{Color, Font, Padding, Point, Rectangle, Renderer, Size};
use std::{cell::RefCell, ops::Range};

type Paragraph = <Renderer as text::Renderer>::Paragraph;

#[derive(Clone, Copy)]
pub(crate) struct Presentation {
    pub font: Font,
    pub size: f32,
    pub line_height: f32,
    pub foreground: Color,
    pub background: Color,
    pub empty: bool,
}

#[derive(Default)]
pub(super) struct Composition {
    value: Option<input_method::Preedit>,
    cursor: Option<Rectangle>,
    shape: RefCell<Shape>,
}

#[derive(Default)]
struct Shape {
    text: text::paragraph::Plain<Paragraph>,
    selection: Option<Range<usize>>,
    selected_bounds: Vec<Rectangle>,
    caret: Option<f32>,
}

impl Shape {
    fn update(&mut self, value: &input_method::Preedit, paint: Presentation) {
        let description = text::Text {
            content: value.content.as_str(), bounds: Size::INFINITE,
            size: paint.size.into(), line_height: paint.line_height.into(), font: paint.font,
            align_x: text::Alignment::Default, align_y: iced::alignment::Vertical::Top,
            shaping: text::Shaping::Advanced, wrapping: text::Wrapping::None,
        };
        let changed = self.text.update(description);
        if !changed && self.selection == value.selection { return; }
        self.selection = value.selection.clone();
        self.selected_bounds.clear();
        self.caret = None;
        let Some(range) = value.selection.as_ref() else { return; };
        let Some(before) = value.content.get(..range.start) else { return; };
        let Some(selected) = value.content.get(range.clone()) else { return; };
        let Some(after) = value.content.get(range.end..) else { return; };
        let spans: [text::Span<'_, (), Font>; 3] = [
            text::Span::new(before), text::Span::new(selected), text::Span::new(after),
        ];
        let measured = Paragraph::with_spans(description.with_content(&spans[..]));
        if range.is_empty() {
            self.caret = Some(measured.span_bounds(0).last().map_or(0.0, |r| r.x + r.width));
        } else {
            self.selected_bounds = measured.span_bounds(1);
        }
    }
}

impl Composition {
    pub fn set(&mut self, content: &str, selection: &Option<Range<usize>>) {
        if content.is_empty() { self.clear(); return; }
        self.value = Some(input_method::Preedit {
            content: content.into(), selection: selection.clone(), text_size: None,
        });
    }

    pub fn clear(&mut self) {
        self.value = None;
        self.cursor = None;
        *self.shape.get_mut() = Shape::default();
    }

    pub fn is_active(&self) -> bool { self.value.is_some() }

    pub fn capture(&mut self, request: &mut iced::advanced::InputMethod) {
        if let iced::advanced::InputMethod::Enabled { cursor, preedit, .. } = request {
            self.cursor = Some(*cursor);
            // Keep the real cursor/purpose/Enabled request. Only the duplicate
            // runtime overlay is replaced by the local on-the-spot painter.
            *preedit = None;
        }
    }

    pub fn draw(&self, renderer: &mut Renderer, paint: Presentation,
        bounds: Rectangle, viewport: &Rectangle) {
        use renderer::Renderer as _;
        let (Some(value), Some(cursor)) = (&self.value, self.cursor) else { return; };
        let text_bounds = bounds.shrink(Padding { top: 4., right: 3., bottom: 4., left: 3. });
        let Some(clip) = text_bounds.intersection(viewport) else { return; };
        let mut shape = self.shape.borrow_mut();
        shape.update(value, paint);
        let size = shape.text.min_bounds();
        let left = cursor.x.min(text_bounds.x + text_bounds.width - size.width).max(text_bounds.x);
        let position = Point::new(left, cursor.y);
        let overlay = Rectangle::new(position, size);
        renderer.with_layer(clip, |renderer| {
            renderer.fill_quad(renderer::Quad { bounds: overlay, ..Default::default() }, paint.background);
            renderer.fill_paragraph(shape.text.raw(), position, paint.foreground, clip);
            underline(renderer, overlay, 1., paint.foreground);
            for selected in &shape.selected_bounds {
                underline(renderer, *selected + (position - Point::ORIGIN), 2., paint.foreground);
            }
            if let Some(x) = shape.caret {
                renderer.fill_quad(renderer::Quad {
                    bounds: Rectangle::new(Point::new(position.x + x, position.y),
                        Size::new(1., (size.height - 2.).max(0.))),
                    ..Default::default()
                }, paint.foreground);
            }
        });
    }
}

fn underline(renderer: &mut Renderer, bounds: Rectangle, height: f32, color: Color) {
    use renderer::Renderer as _;
    renderer.fill_quad(renderer::Quad {
        bounds: Rectangle::new(Point::new(bounds.x, bounds.y + bounds.height - height),
            Size::new(bounds.width, height)),
        ..Default::default()
    }, color);
}
