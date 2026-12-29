//! Pure visible-bounds operation: accumulate ancestor scroll transforms without app dependencies.
use iced::advanced::widget::{
    Id, Operation,
    operation::{Outcome, Scrollable as ScrollState},
};
use iced::{Rectangle, Vector};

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

pub(super) struct FindTrigger {
    trigger: Id,
    found: Option<Rectangle>,
    context: Context,
    pending: Option<Context>,
}
impl FindTrigger {
    pub(super) fn new(trigger: &'static str) -> Self {
        Self {
            trigger: Id::new(trigger),
            found: None,
            context: Context::default(),
            pending: None,
        }
    }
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
        if id == Some(&self.trigger) {
            self.found = self.context.visible(bounds);
        }
    }
    fn finish(&self) -> Outcome<Option<Rectangle>> {
        Outcome::Some(self.found)
    }
}
