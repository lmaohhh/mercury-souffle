//! Reading Inbox uses the real trigger geometry and rejects stale measurement replies.
use super::*;
use crate::interaction_tests::isolated_ui_test;
use iced_core::{
    Rectangle,
    renderer::Headless,
    widget::{Id, Operation},
};

#[derive(Default)]
struct Measured {
    trigger: Option<Rectangle>,
    heading: Option<Rectangle>,
}
impl Operation for Measured {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
        operate(self);
    }
    fn container(&mut self, id: Option<&Id>, bounds: Rectangle) {
        if id == Some(&Id::new(TRIGGER)) {
            self.trigger = Some(bounds);
        }
    }
    fn text(&mut self, _: Option<&Id>, bounds: Rectangle, text: &str) {
        if text == "Notifications & updates" {
            self.heading = Some(bounds);
        }
    }
}
fn measure(app: &Mercury, renderer: &mut iced::Renderer, size: iced::Size) -> Measured {
    let mut ui = iced_runtime::UserInterface::build(app.view(), size, Default::default(), renderer);
    let mut found = Measured::default();
    ui.operate(renderer, &mut found);
    found
}

#[test]
fn reading_inbox_popup_uses_its_sidebar_trigger_not_the_portal_rail_foot() {
    isolated_ui_test(|| {
        let (mut app, _) = Mercury::new();
        app.onboarding.open = false;
        app.sidebar_open = true;
        let mut renderer = iced::futures::executor::block_on(<iced::Renderer as Headless>::new(
            crate::appearance::UI_FONT,
            16.into(),
            Some("tiny-skia"),
        ))
        .unwrap();
        for flipped in [false, true] {
            app.flipped = flipped;
            for width in [780.0, 1220.0, 2560.0] {
                let size = iced::Size::new(width, 900.0);
                let trigger = measure(&app, &mut renderer, size)
                    .trigger
                    .expect("visible Inbox trigger");
                let _ = update(&mut app, Action::Toggle);
                let revision = app.tray.revision;
                let _ = update(&mut app, Action::Anchor(revision, Some(trigger)));
                let heading = measure(&app, &mut renderer, size)
                    .heading
                    .expect("open tray heading");
                assert!(
                    (heading.y - trigger.y - 24.0).abs() < 1.0,
                    "tray follows trigger row, not old rail bottom"
                );
                assert!(heading.x >= 0.0 && heading.x + heading.width <= width);
                let _ = update(&mut app, Action::Close);
                let _ = update(&mut app, Action::Anchor(revision, Some(trigger)));
                assert!(!app.tray.open, "late measurements cannot reopen the tray");
                let _ = update(&mut app, Action::Toggle);
                let _ = update(&mut app, Action::Anchor(revision, Some(trigger)));
                assert!(
                    app.tray.anchor.is_none(),
                    "previous opening cannot anchor a new tray"
                );
                let _ = update(&mut app, Action::Close);
            }
        }
    });
}

#[test]
fn reading_inbox_geometry_clamps_only_its_popup_to_narrow_viewports() {
    let anchor = Rectangle {
        x: 12.0,
        y: 220.0,
        width: 230.0,
        height: 30.0,
    };
    let wide = reading_popup_bounds(anchor, iced::Size::new(1220.0, 900.0));
    assert_eq!((wide.x, wide.y, wide.width), (250.0, 220.0, 432.0));
    let narrow = reading_popup_bounds(anchor, iced::Size::new(360.0, 600.0));
    assert_eq!(
        (narrow.x, narrow.y, narrow.width, narrow.height),
        (8.0, 220.0, 344.0, 372.0)
    );
    let trailing = Rectangle { x: 990.0, ..anchor };
    assert_eq!(
        reading_popup_bounds(trailing, iced::Size::new(1220.0, 900.0)).x,
        550.0
    );
}
