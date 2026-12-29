use super::*;
use mercury_engine::EndpointProtocol;

#[test]
fn protocol_edit_is_draft_only_and_save_cancel_preserve_endpoint_ownership() {
    crate::interaction_tests::isolated_ui_test(|| {
        let (mut app, _) = Mercury::new();
        let dir = tempfile::tempdir().unwrap();
        let vault = EndpointStore::open(dir.path()).unwrap();
        app.models.vault = Some(vault.clone());
        app.config = Config { base_url:"http://127.0.0.1:1/custom".into(), model:"fixture".into(), api_key:"fixture-key".into(), ..Default::default() };
        app.models.options = GenerationOptions { max_output_tokens:Some(321), ..Default::default() };
        let active = app.config.clone();
        let prefs = || std::fs::read(Preferences::path().unwrap()).ok();
        let before = prefs();
        let revision = app.chat.settings_revision;
        let _ = app.update(Message::SettingsView(settings::View::CustomEndpoints));
        for protocol in EndpointProtocol::ALL {
            let options = serde_json::json!(app.models.options);
            let owner = app.catalog_request();
            let _ = app.update(Message::Models(Action::EndpointProtocol(Some(protocol))));
            assert_eq!(app.config.endpoint_protocol, Some(protocol));
            assert_eq!(app.config.api_key, active.api_key);
            assert_eq!(app.config.base_url, active.base_url);
            assert_eq!(app.config.model, active.model);
            assert_eq!(serde_json::json!(app.models.options), options);
            assert_eq!(app.chat.settings_revision, revision);
            assert_eq!(prefs(), before);
            assert!(vault.list().unwrap().is_empty());
            let _ = app.update(Message::Models(Action::Loaded(owner, Err("stale catalog".into()))));
            assert!(app.models.error.is_none());
        }
        let _ = app.update(Message::Models(Action::CancelEndpoint));
        assert!(app.config == active);
        let _ = app.update(Message::SettingsView(settings::View::CustomEndpoints));
        let _ = app.update(Message::Models(Action::EndpointProtocol(Some(EndpointProtocol::Responses))));
        let _ = app.update(Message::Models(Action::SaveEndpoint));
        assert!(app.models.error.is_none(), "{:?}", app.models.error);
        let id = app.models.selected_endpoint.clone().unwrap();
        assert_eq!(vault.config(&id).unwrap().endpoint_protocol,Some(EndpointProtocol::Responses));
        let _ = app.update(Message::Models(Action::EndpointProtocol(Some(EndpointProtocol::Messages))));
        let _ = app.update(Message::Models(Action::CancelEndpoint));
        assert_eq!(app.config.endpoint_protocol, Some(EndpointProtocol::Responses));
        assert_eq!(app.models.selected_endpoint.as_deref(),Some(id.as_str()));
        let _ = app.update(Message::Models(Action::UseEndpoint(id)));
        assert_eq!(app.config.endpoint_protocol, Some(EndpointProtocol::Responses));
    });
}

#[test]
fn protocol_action_rejects_busy_managed_and_non_form_injection() {
    crate::interaction_tests::isolated_ui_test(|| {
        let (mut app, _) = Mercury::new();
        app.config = Config { base_url:"https://example.test/v1".into(), model:"fixture".into(), ..Default::default() };
        let edit = || Message::Models(Action::EndpointProtocol(Some(EndpointProtocol::Responses)));
        app.screen = Screen::Chat;
        let _ = app.update(edit());
        assert!(app.config.endpoint_protocol.is_none());
        let _ = app.update(Message::SettingsView(settings::View::CustomEndpoints));
        app.running = true; let _ = app.update(edit()); assert!(app.config.endpoint_protocol.is_none());
        app.running = false; app.chat.submitting = true; let _ = app.update(edit()); assert!(app.config.endpoint_protocol.is_none());
        app.chat.submitting = false; app.chat.held.applying = true; let _ = app.update(edit()); assert!(app.config.endpoint_protocol.is_none());
        app.chat.held.applying = false;
        app.config.base_url = "https://chatgpt.com/backend-api/codex".into();
        let _ = app.update(edit()); assert!(app.config.endpoint_protocol.is_none());
    });
}

#[test]
fn failed_protocol_save_does_not_apply_or_replace_held_baseline() {
    crate::interaction_tests::isolated_ui_test(|| {
        let (mut app, _) = Mercury::new();
        app.config = Config { base_url:"http://127.0.0.1:1/v1".into(), model:"fixture".into(), ..Default::default() };
        let active = app.config.clone();
        let _ = app.update(Message::SettingsView(settings::View::CustomEndpoints));
        let _ = app.update(Message::Models(Action::EndpointProtocol(Some(EndpointProtocol::Responses))));
        app.models.vault = None;
        let revision = app.chat.settings_revision;
        let _ = app.update(Message::Models(Action::SaveEndpoint));
        assert!(app.models.error.is_some());
        assert_eq!(app.chat.settings_revision,revision);
        let _ = app.update(Message::Models(Action::CancelEndpoint));
        assert!(app.config == active);
    });
}

#[test]
fn api_key_protocol_draft_discards_on_another_settings_page() {
    crate::interaction_tests::isolated_ui_test(|| {
        let (mut app, _) = Mercury::new();
        app.config = Config { base_url:mercury_engine::OPENAI.into(), model:"fixture".into(), api_key:"fixture-key".into(), ..Default::default() };
        let _ = app.update(Message::SettingsView(settings::View::ApiKeys));
        let revision = app.chat.settings_revision;
        let _ = app.update(Message::Models(Action::EndpointProtocol(Some(EndpointProtocol::Responses))));
        assert_eq!(app.config.endpoint_protocol,Some(EndpointProtocol::Responses));
        assert_eq!(app.chat.settings_revision,revision);
        let _ = app.update(Message::SettingsView(settings::View::CustomEndpoints));
        assert!(app.config.endpoint_protocol.is_none());
    });
}
