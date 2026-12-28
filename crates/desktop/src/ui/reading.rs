//! Reading layout geometry. All slots come from the native editor and action owners.
use iced::{
    Alignment, Border, Color, Element, Fill,
    widget::{Space, column, container, row},
};

pub(super) const WIDTH: f32 = 680.0;

pub(super) fn composer<'a, M: 'a>(
    attach: Element<'a, M>,
    editor: Element<'a, M>,
    actions: Element<'a, M>,
    model: Element<'a, M>,
    extras: Element<'a, M>,
    toggle: Element<'a, M>,
    background: Color,
    border: Color,
) -> Element<'a, M> {
    // The editor is always the second child. Opening extras cannot recreate
    // the text editor, drop a selection or move the send/stop button off row.
    let field = container(
        row![attach, editor, actions, toggle]
            .align_y(Alignment::Center)
            .spacing(3),
    )
    .width(Fill)
    .padding([7, 9])
    .style(move |_| container::Style {
        background: Some(background.into()),
        border: Border {
            color: border,
            radius: 15.0.into(),
            width: 1.0,
        },
        ..Default::default()
    });
    column![
        field,
        row![extras, Space::new().width(Fill), model]
            .align_y(Alignment::Center)
            .padding([0, 5])
            .spacing(6)
    ]
    .spacing(5)
    .width(Fill)
    .into()
}

/// The outer column includes the transcript's existing 24 px side padding.
pub(super) fn column_width(reading: bool, normal: f32) -> f32 {
    if reading { WIDTH } else { normal }
}

pub(super) fn main_panes<'a, M: 'a>(
    main: Element<'a, M>,
    sidebar: Option<Element<'a, M>>,
    detail: Option<Element<'a, M>>,
    tools: Option<Element<'a, M>>,
    flipped: bool,
    divider: impl Fn() -> Element<'a, M>,
) -> Element<'a, M> {
    let (left, right) = if flipped { (detail, sidebar) } else { (sidebar, detail) };
    let mut panes = row![].height(Fill);
    if let Some(left) = left {
        panes = panes.push(left).push(divider());
    }
    panes = panes.push(container(main).width(Fill).height(Fill));
    if let Some(right) = right {
        panes = panes.push(divider()).push(right);
    }
    if let Some(tools) = tools {
        panes = panes.push(tools);
    }
    panes.into()
}
