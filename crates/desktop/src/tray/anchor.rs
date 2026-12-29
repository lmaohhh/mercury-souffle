//! Measure the Reading Inbox in visible coordinates and discard anchors when its layout changes.
use super::{Action, Mercury, Message, TRIGGER};
use iced::advanced::widget::{
    Id, Operation,
    operation::{Outcome, Scrollable as ScrollState},
};
use iced::{
    Element, Event, Rectangle, Subscription, Vector,
    widget::{Scrollable, scrollable},
};

pub(super) const SIDEBAR: &str = "reading.sidebar";

#[derive(Clone, Copy, Default)]
struct Context {
    offset: Vector,
    clip: Option<Rectangle>,
}
impl Context {
    fn translated(self, bounds: Rectangle) -> Rectangle {
        Rectangle {
            x: bounds.x + self.offset.x,
            y: bounds.y + self.offset.y,
            ..bounds
        }
    }
    fn visible(self, bounds: Rectangle) -> Option<Rectangle> {
        let bounds = self.translated(bounds);
        self.clip
            .map_or(Some(bounds), |clip| bounds.intersection(&clip))
    }
}

#[derive(Default)]
pub(super) struct FindTrigger {
    found: Option<Rectangle>,
    context: Context,
    pending: Option<Context>,
}
impl Operation<Option<Rectangle>> for FindTrigger {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation<Option<Rectangle>>)) {
        // Iced reports a scrollable's transform immediately before traversing its raw child.
        // Restore the ancestor context afterwards: sibling scroll offsets must never leak.
        let previous = self.context;
        if let Some(context) = self.pending.take() {
            self.context = context;
        }
        operate(self);
        self.context = previous;
    }
    fn scrollable(
        &mut self,
        _: Option<&Id>,
        bounds: Rectangle,
        _: Rectangle,
        translation: Vector,
        _: &mut dyn ScrollState,
    ) {
        let clip = self.context.visible(bounds).unwrap_or_default();
        self.pending = Some(Context {
            offset: self.context.offset - translation,
            clip: Some(clip),
        });
    }
    fn container(&mut self, id: Option<&Id>, bounds: Rectangle) {
        if id == Some(&Id::new(TRIGGER)) {
            self.found = self.context.visible(bounds);
        }
    }
    fn finish(&self) -> Outcome<Option<Rectangle>> {
        Outcome::Some(self.found)
    }
}

pub(crate) fn sidebar_scroll<'a>(
    body: impl Into<Element<'a, Message>>,
    reading: bool,
) -> Scrollable<'a, Message> {
    let body = scrollable(body).height(iced::Fill);
    if reading {
        body.id(SIDEBAR)
            .on_scroll(|_| Message::Tray(Action::Relayout))
    } else {
        body
    }
}

pub(crate) fn subscription(app: &Mercury) -> Subscription<Message> {
    if app.reading && app.tray.open {
        iced::event::listen_with(window_event)
    } else {
        Subscription::none()
    }
}

pub(super) fn window_event(
    event: Event,
    _: iced::event::Status,
    window: iced::window::Id,
) -> Option<Message> {
    match event {
        Event::Window(iced::window::Event::Resized(_) | iced::window::Event::Rescaled(_)) => {
            Some(Message::Tray(Action::WindowChanged(window)))
        }
        _ => None,
    }
}

pub(crate) fn before_update(app: &mut Mercury, message: &Message) {
    if !app.reading || !app.tray.open {
        return;
    }
    let changed = match message {
        Message::WindowFrame(crate::window_frame::Action::Resized(id))
        | Message::Tray(Action::WindowChanged(id)) => Some(*id) == app.webview.window,
        Message::Tray(Action::Relayout)
        | Message::FlipPanes
        | Message::ToggleSidebar
        | Message::ToggleLayout
        | Message::Reading(_)
        | Message::Appearance(_)
        | Message::PortalLayout { .. }
        | Message::PortalArtwork(_)
        | Message::Navigate(_)
        | Message::Hud(_)
        | Message::WindowId(_) => true,
        _ => false,
    };
    if changed {
        app.tray.close();
    }
}

pub(super) fn close_on_toggle(app: &Mercury) -> bool {
    app.tray.open || (app.reading && app.hud.on)
}

pub(super) fn apply(app: &mut Mercury, revision: u64, bounds: Option<Rectangle>) {
    if app.reading && !app.hud.on && app.tray.open && revision == app.tray.revision {
        app.tray.anchor = bounds;
    }
}
