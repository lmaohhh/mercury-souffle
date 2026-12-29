use super::*;
use mercury_engine::EndpointProtocol;

#[test]
fn current_agent_embedded_providers_obeys_draft_save_and_cancel() {
    crate::interaction_tests::isolated_ui_test(|| {
        let (mut app,_)=Mercury::new();
        app.config=mercury_engine::Config { base_url:"http://127.0.0.1:1/v1".into(),model:"fixture".into(),..Default::default() };
        let baseline=app.config.clone();
        app.screen=crate::Screen::Profiles;
        app.profiles.selected=Some(app.profiles.current_name().to_owned());
        let _=app.update(Message::Profile(Action::Settings(Some(Section::Providers))));
        assert!(current_provider_form(&app));
        let revision=app.chat.settings_revision;
        let _=app.update(Message::Models(crate::models::Action::EndpointProtocol(Some(EndpointProtocol::Responses))));
        assert_eq!(app.config.endpoint_protocol,Some(EndpointProtocol::Responses));
        assert_eq!(app.chat.settings_revision,revision);
        let _=app.update(Message::Models(crate::models::Action::CancelEndpoint));
        assert!(app.config==baseline);
        assert!(!current_provider_form(&app));
    });
}
