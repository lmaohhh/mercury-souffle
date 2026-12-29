//! Production-operation regressions for scroll transforms and invalidated Reading Inbox anchors.
use super::*;
use crate::interaction_tests::isolated_ui_test;
use iced_core::{
    Rectangle, Size,
    renderer::Headless,
    widget::{Id, Operation, operation},
};
use std::sync::{Arc, Mutex};

fn renderer() -> iced::Renderer {
    iced::futures::executor::block_on(<iced::Renderer as Headless>::new(
        crate::appearance::UI_FONT,
        16.into(),
        Some("tiny-skia"),
    ))
    .unwrap()
}

fn production_bounds(
    ui: &mut iced_runtime::UserInterface<'_, Message, iced::Theme, iced::Renderer>,
    renderer: &iced::Renderer,
) -> Option<Rectangle> {
    let result = Arc::new(Mutex::new(None));
    let output = Arc::clone(&result);
    let mut operation = operation::map(super::anchor::FindTrigger::default(), move |bounds| {
        *output.lock().unwrap() = Some(bounds);
    });
    ui.operate(renderer, &mut operation);
    assert!(matches!(operation.finish(), operation::Outcome::Some(())));
    let measured = result
        .lock()
        .unwrap()
        .expect("the production operation finished");
    measured
}

fn scroll(
    ui: &mut iced_runtime::UserInterface<'_, Message, iced::Theme, iced::Renderer>,
    renderer: &iced::Renderer,
    id: &str,
    y: f32,
) {
    ui.operate(
        renderer,
        &mut operation::scrollable::scroll_to(
            Id::new(id.to_owned()),
            operation::scrollable::AbsoluteOffset {
                x: None,
                y: Some(y),
            },
        ),
    );
}

#[derive(Default)]
struct SidebarGeometry {
    raw: Option<Rectangle>,
    viewport: Option<Rectangle>,
    translation: iced::Vector,
}
impl Operation for SidebarGeometry {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
        operate(self);
    }
    fn container(&mut self, id: Option<&Id>, bounds: Rectangle) {
        if id == Some(&Id::new(TRIGGER)) {
            self.raw = Some(bounds);
        }
    }
    fn scrollable(
        &mut self,
        id: Option<&Id>,
        bounds: Rectangle,
        _: Rectangle,
        translation: iced::Vector,
        _: &mut dyn operation::Scrollable,
    ) {
        if id == Some(&Id::new(super::anchor::SIDEBAR)) {
            self.viewport = Some(bounds);
            self.translation = translation;
        }
    }
}

#[test]
fn reading_inbox_production_operation_measures_the_programmatically_scrolled_real_sidebar() {
    isolated_ui_test(|| {
        let (mut app, _) = Mercury::new();
        app.onboarding.open = false;
        app.sidebar_open = true;
        let mut renderer = renderer();
        let _ = app.update(Message::Tray(Action::Toggle));
        let mut ui = iced_runtime::UserInterface::build(
            app.view(),
            Size::new(1220.0, 300.0),
            Default::default(),
            &mut renderer,
        );
        scroll(&mut ui, &renderer, super::anchor::SIDEBAR, 16.0);
        let mut geometry = SidebarGeometry::default();
        ui.operate(&renderer, &mut geometry);
        assert!(
            geometry.translation.y > 0.0,
            "the fixture must actually scroll the real sidebar"
        );
        let raw = geometry.raw.expect("real Inbox trigger");
        let expected = (raw - geometry.translation).intersection(&geometry.viewport.unwrap());
        assert_eq!(production_bounds(&mut ui, &renderer), expected);
        assert_ne!(
            expected,
            Some(raw),
            "this regression cannot pass with raw child coordinates"
        );
    });
}

#[test]
fn reading_inbox_production_operation_scopes_nested_scrolls_and_clips_the_trigger() {
    use iced::widget::{Space, column, container, row, scrollable};
    let unrelated = scrollable(Space::new().width(80).height(800))
        .id("unrelated")
        .width(80)
        .height(180);
    let inner = scrollable(column![
        Space::new().height(120),
        container(Space::new().height(40)).width(120).id(TRIGGER),
        Space::new().height(300)
    ])
    .id("inner")
    .width(160)
    .height(120);
    let outer = scrollable(column![
        Space::new().height(60),
        inner,
        Space::new().height(300)
    ])
    .id("outer")
    .width(160)
    .height(180);
    let element: Element<'_, Message> = row![unrelated, outer].spacing(20).into();
    let mut renderer = renderer();
    let mut ui = iced_runtime::UserInterface::build(
        element,
        Size::new(600.0, 300.0),
        Default::default(),
        &mut renderer,
    );
    scroll(&mut ui, &renderer, "unrelated", 90.0);
    scroll(&mut ui, &renderer, "outer", 30.0);
    scroll(&mut ui, &renderer, "inner", 100.0);
    assert_eq!(
        production_bounds(&mut ui, &renderer),
        Some(Rectangle {
            x: 100.0,
            y: 50.0,
            width: 120.0,
            height: 40.0
        })
    );
    scroll(&mut ui, &renderer, "inner", 145.0);
    assert_eq!(
        production_bounds(&mut ui, &renderer),
        Some(Rectangle {
            x: 100.0,
            y: 30.0,
            width: 120.0,
            height: 15.0
        })
    );
    scroll(&mut ui, &renderer, "inner", 180.0);
    assert_eq!(
        production_bounds(&mut ui, &renderer),
        None,
        "offscreen Inbox cannot anchor a popup"
    );
}

fn open_real_inbox(app: &mut Mercury, renderer: &mut iced::Renderer) -> u64 {
    app.onboarding.open = false;
    app.sidebar_open = true;
    let _ = app.update(Message::Tray(Action::Toggle));
    let revision = app.tray.revision;
    let anchor = {
        let mut ui = iced_runtime::UserInterface::build(
            app.view(),
            Size::new(1220.0, 900.0),
            Default::default(),
            renderer,
        );
        production_bounds(&mut ui, renderer).expect("visible Inbox")
    };
    let _ = app.update(Message::Tray(Action::Anchor(revision, Some(anchor))));
    assert!(app.tray.open && app.tray.anchor.is_some());
    revision
}

fn assert_invalidated(app: &mut Mercury, revision: u64) {
    assert!(!app.tray.open && app.tray.anchor.is_none());
    assert_ne!(
        app.tray.revision, revision,
        "closing must fence pending operations"
    );
    let _ = app.update(Message::Tray(Action::Anchor(
        revision,
        Some(Rectangle::default()),
    )));
    assert!(
        !app.tray.open && app.tray.anchor.is_none(),
        "late measurement cannot restore the anchor"
    );
}

#[test]
fn reading_inbox_open_then_main_resize_invalidates_without_remeasuring_and_ignores_hud_resize() {
    isolated_ui_test(|| {
        let (mut app, _) = Mercury::new();
        let main = iced::window::Id::unique();
        let hud = iced::window::Id::unique();
        app.webview.window = Some(main);
        app.hud.window = Some(hud);
        app.flipped = true;
        let mut renderer = renderer();
        let revision = open_real_inbox(&mut app, &mut renderer);
        let _ = app.update(Message::WindowFrame(crate::window_frame::Action::Resized(
            hud,
        )));
        assert!(
            app.tray.open,
            "HUD resize does not own the main-window popup"
        );
        let _ = app.update(Message::WindowFrame(crate::window_frame::Action::Resized(
            main,
        )));
        assert_invalidated(&mut app, revision);
        // Reopen at the original size, then deliver the actual subscription's resized event.
        // Do not remeasure at the new width: the stale-anchor bug happened while already open.
        let revision = open_real_inbox(&mut app, &mut renderer);
        let message = super::anchor::window_event(
            iced::Event::Window(iced::window::Event::Resized(Size::new(2560.0, 900.0))),
            iced::event::Status::Ignored,
            main,
        )
        .unwrap();
        let _ = app.update(message);
        assert_invalidated(&mut app, revision);
    });
}

#[test]
fn reading_inbox_invalidates_on_sidebar_flip_scale_and_scroll_but_keeps_non_reading_resize_behavior()
 {
    isolated_ui_test(|| {
        let (mut app, _) = Mercury::new();
        let main = iced::window::Id::unique();
        app.webview.window = Some(main);
        let mut renderer = renderer();
        for message in [
            Message::FlipPanes,
            Message::ToggleSidebar,
            Message::Appearance(crate::appearance::Action::UiScale(125)),
            Message::Tray(Action::Relayout),
        ] {
            let revision = open_real_inbox(&mut app, &mut renderer);
            let _ = app.update(message);
            assert_invalidated(&mut app, revision);
        }
        let revision = open_real_inbox(&mut app, &mut renderer);
        let rescaled = super::anchor::window_event(
            iced::Event::Window(iced::window::Event::Rescaled(1.5)),
            iced::event::Status::Captured,
            main,
        )
        .unwrap();
        let _ = app.update(rescaled);
        assert_invalidated(&mut app, revision);
        app.hud.on = true;
        let _ = app.update(Message::Tray(Action::Toggle));
        assert!(
            !app.tray.open,
            "the HUD has no Reading Inbox trigger or tray layer"
        );
        app.hud.on = false;
        let _ = app.update(Message::PortalLayout { classic: false });
        let _ = app.update(Message::Tray(Action::Toggle));
        let _ = app.update(Message::WindowFrame(crate::window_frame::Action::Resized(
            main,
        )));
        assert!(app.tray.open, "Current keeps its existing resize behavior");
    });
}
