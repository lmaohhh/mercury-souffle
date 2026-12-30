use super::*;
use mercury_engine::EndpointProtocol;

#[test]
fn other_agent_protocol_form_is_root_owned_draft_and_reopens_from_its_store() {
    let a=tempfile::tempdir().unwrap();
    let b=tempfile::tempdir().unwrap();
    let mut state=State::load(a.path());
    update(&mut state,Action::FormName("Endpoint A".into()));
    update(&mut state,Action::FormUrl("https://example.test/v1".into()));
    update(&mut state,Action::FormModel("fixture".into()));
    update(&mut state,Action::FormKey("key-a".into()));
    for protocol in EndpointProtocol::ALL {
        update(&mut state,Action::FormProtocol(Some(protocol)));
        assert_eq!(state.form.endpoint_protocol,Some(protocol));
        assert!(state.store().unwrap().list().unwrap().is_empty());
        assert!(!b.path().join("providers/endpoints.json").exists());
    }
    update(&mut state,Action::CancelForm);
    assert!(state.form.endpoint_protocol.is_none());
    assert!(state.store().unwrap().list().unwrap().is_empty());
    update(&mut state,Action::FormName("Endpoint A".into()));
    update(&mut state,Action::FormUrl("https://example.test/v1".into()));
    update(&mut state,Action::FormModel("fixture".into()));
    update(&mut state,Action::FormKey("key-a".into()));
    update(&mut state,Action::FormProtocol(Some(EndpointProtocol::Responses)));
    update(&mut state,Action::Add);
    assert!(state.error.is_none(),"{:?}",state.error);
    let reopened=State::load(a.path());
    let endpoint=&reopened.endpoints[0];
    assert_eq!(reopened.store().unwrap().config(&endpoint.id).unwrap().endpoint_protocol,Some(EndpointProtocol::Responses));
    assert!(!b.path().join("providers/endpoints.json").exists());
    let other=State::load(b.path());
    assert!(other.form.endpoint_protocol.is_none());
    assert!(other.endpoints.is_empty());
}
