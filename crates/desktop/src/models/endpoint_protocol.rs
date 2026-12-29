//! Endpoint draft edits and asynchronous save-completion ownership.
use super::*;
use mercury_engine::EndpointProtocol;

pub(super) fn edit(app: &mut Mercury, protocol: Option<EndpointProtocol>) {
    if app.running || app.chat.submitting || app.chat.held.applying || !app.drafting_endpoint()
        || !app.config.endpoint_protocol_editable() || app.config.endpoint_protocol == protocol {
        return;
    }
    app.config.endpoint_protocol = protocol;
    app.models.invalidate();
}

pub(super) fn save(app: &mut Mercury, close: bool) -> Task<Message> {
    match app.persist_provider(close) {
        Ok(()) => {
            app.note(tr("Provider settings saved"));
            let refresh = app.refresh_perception_runtime();
            let push = app.apply_with_usage(false);
            if !close { return Task::batch([app.discover_saved_models(), refresh, push]); }
            Task::batch([refresh, push])
        }
        Err(error) => { app.models.error = Some(error); Task::none() }
    }
}

pub(super) fn cancel(app: &mut Mercury) -> Task<Message> {
    if app.running || app.chat.submitting || app.chat.held.applying || !app.drafting_endpoint() {
        return Task::none();
    }
    app.models.picker = false;
    if app.screen == Screen::Profiles {
        return crate::profiles::update(app, crate::profiles::Action::Settings(None));
    }
    app.screen = Screen::Chat;
    Task::none()
}

fn restore(app: &mut Mercury, active: ActiveProvider) {
    app.config = active.config;
    app.models.selected_endpoint = active.selected_endpoint;
    app.models.endpoint_name = active.endpoint_name;
    app.models.cliproxyapi_group = Default::default();
    app.models.invalidate();
    app.models.restore_catalog(&app.config);
    app.models.options = active.options;
    app.models.show_options();
}

pub(super) fn settle(app: &mut Mercury, draft: EndpointDraft) -> bool {
    let context = app.endpoint_form_context();
    let mut restored = false;
    if draft.context.is_some() && context != draft.context {
        // A different settings page discards the abandoned form. A preset opens its own new form.
        let form = draft.opens_form.then(|| app.active_provider());
        if let Some(active) = app.models.held.take() {
            restore(app, active);
            restored = true;
        }
        if context.is_some() { app.models.held = Some(app.active_provider()); }
        if let Some(form) = form { restore(app, form); }
    } else if context.is_some() && let Some(active) = draft.active {
        app.models.held = Some(active);
    }
    restored || (context.is_some() && !draft.uses_saved)
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct ProviderPushRequest {
    id: uuid::Uuid,
    owner: u64,
    epoch: u64,
    model: String,
    options: serde_json::Value,
    mode: connections::Mode,
    gateway: Option<String>,
}

impl ProviderPushRequest {
    pub(super) fn begin(app: &mut Mercury) -> Self {
        let request = Self { id:uuid::Uuid::new_v4(), owner:app.catalog_owner(), epoch:app.run_id,
            model:app.config.model.clone(), options:serde_json::json!(app.models.options),
            mode:app.connections.config.mode, gateway:app.chat.route_key() };
        app.models.provider_push = Some(request.clone());
        request
    }

    fn matches(&self, app: &Mercury) -> bool {
        app.models.provider_push.as_ref() == Some(self) && self.owner == app.catalog_owner()
            && self.epoch == app.run_id && self.model == app.config.model
            && self.options == serde_json::json!(app.models.options)
            && self.mode == app.connections.config.mode && self.gateway == app.chat.route_key()
    }
}

pub(super) fn provider_pushed(app: &mut Mercury, request: ProviderPushRequest, result: Result<serde_json::Value, String>) -> Task<Message> {
    if !request.matches(app) { return Task::none(); }
    app.models.provider_push = None;
    complete(app, result)
}

/// Specialized usage completions retain their own existing request/owner fence before calling.
pub(super) fn complete(app: &mut Mercury, result: Result<serde_json::Value, String>) -> Task<Message> {
    match result {
        Ok(_) => { app.note(tr("Provider applied to the remote gateway")); app.refresh_gateway_chat() }
        Err(error) => { app.models.error = Some(error); Task::none() }
    }
}
