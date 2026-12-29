//! Presentational native endpoint API-format control. The caller owns the draft and Save.
use crate::{appearance::{self, text}, i18n::tr};
use mercury_engine::{Config, EndpointProtocol, models::GenerationOptions};
use iced::{Element, widget::{button, column, row}};

pub(super) fn control<'a, M: Clone + 'a>(
    config: &Config, options: &GenerationOptions, enabled: bool,
    edit: impl Fn(Option<EndpointProtocol>) -> M,
) -> Element<'a, M> {
    let editable = config.endpoint_protocol_editable();
    let mut choices = row![].spacing(6).wrap();
    for protocol in EndpointProtocol::ALL {
        let selected = editable && config.endpoint_protocol == Some(protocol);
        choices = choices.push(button(text(protocol.label()).size(12))
            .on_press_maybe((editable && enabled).then(|| edit(Some(protocol))))
            .padding([6, 9]).style(if selected { button::primary } else { button::secondary }));
    }
    let automatic = if editable && config.endpoint_protocol.is_none() { tr("Automatic (unchanged)") }
        else if editable { tr("Explicit endpoint setting — applies when saved") }
        else { tr("Managed by provider — use its sign-in or specialized controls") };
    let preview = match config.endpoint_route_preview(options) {
        Ok(route) if route.catalog_pending => tr("Managed by CLIProxyAPI — the selected model/group determines the effective format; see proxy controls.").to_owned(),
        Ok(route) => format!("{} · POST {}", route.protocol.label(), route.path),
        Err(_) => tr("Enter a valid base URL to preview the request path.").to_owned(),
    };
    let mut body = column![text(tr("API format")).size(12).font(iced::Font { weight:iced::font::Weight::Medium, ..appearance::font() }), choices,
        text(automatic).size(12), text(preview).size(12)].spacing(6);
    if editable && config.endpoint_protocol.is_some() {
        body = body.push(button(text(tr("Reset to automatic")).size(11))
            .style(button::text).on_press_maybe(enabled.then(|| edit(None))));
    }
    body.into()
}

#[cfg(test)]
mod tests;
