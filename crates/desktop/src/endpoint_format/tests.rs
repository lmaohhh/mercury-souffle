use super::*;
use crate::{Message, models::Action};
#[test]
fn native_buttons_bind_the_three_typed_values_and_respect_managed_busy() {
    use crate::interaction_tests::{click_label, element_texts, isolated_ui_test};
    isolated_ui_test(|| {
        let mut config = Config { base_url:"https://example.test/custom/responses".into(), ..Default::default() };
        let options = GenerationOptions::default();
        let edit = |choice| Message::Models(Action::EndpointProtocol(choice));
        for (label, protocol) in [("Chat Completions",EndpointProtocol::ChatCompletions),("Responses",EndpointProtocol::Responses),("Messages",EndpointProtocol::Messages)] {
            assert!(matches!(click_label(control(&config,&options,true,edit),label).as_slice(),[Message::Models(Action::EndpointProtocol(Some(chosen)))] if *chosen == protocol));
            assert!(click_label(control(&config,&options,false,edit),label).is_empty());
        }
        assert!(config.endpoint_protocol.is_none(), "rendering is not an edit");
        config.endpoint_protocol=Some(EndpointProtocol::Responses);
        assert!(element_texts(control(&config,&options,true,edit)).contains(&"Responses · POST /custom/responses".to_owned()));
        config.base_url="https://chatgpt.com/backend-api/codex".into();
        assert!(click_label(control(&config,&options,true,edit),"Messages").is_empty());
    });
}
