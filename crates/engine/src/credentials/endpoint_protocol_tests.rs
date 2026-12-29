use super::*;
use crate::EndpointProtocol;

#[test]
fn legacy_auto_and_opaque_routes_survive_noop_rename_and_key_rotation() {
    let home = tempfile::tempdir().unwrap();
    fs::write(home.path().join(".sealed-in-tests"), []).unwrap();
    let store = EndpointStore::open(home.path()).unwrap();
    let legacy = Config { base_url:"https://example.test/v1".into(), model:"fixture".into(), api_key:"fixture-key".into(), ..Default::default() };
    let opaque = NativeRoute { protocol:Some("vendor-future".into()), reasoning_field:Some("opaque_reasoning".into()), ..Default::default() };
    store.save_with_route("legacy", "Legacy", &legacy, &opaque).unwrap();
    let bytes = || fs::read_to_string(home.path().join("endpoints.json")).unwrap();
    assert!(!bytes().contains("endpoint_protocol"));
    let loaded = store.config("legacy").unwrap();
    assert!(loaded.endpoint_protocol.is_none());
    store.save(Some("legacy"),"Renamed", &loaded).unwrap();
    assert!(!bytes().contains("endpoint_protocol"));
    assert_eq!(store.native_route("legacy").unwrap(),Some(opaque.clone()));
    for protocol in EndpointProtocol::ALL {
        let chosen = Config { endpoint_protocol:Some(protocol), ..legacy.clone() };
        store.save(Some(protocol.as_str()),"Same URL and model",&chosen).unwrap();
        let mut rotated = store.config(protocol.as_str()).unwrap();
        rotated.api_key="rotated-fixture-key".into();
        store.save(Some(protocol.as_str()),"Rotated",&rotated).unwrap();
        assert_eq!(store.pool_config(protocol.as_str()).unwrap().endpoint_protocol,Some(protocol));
        assert_eq!(store.list().unwrap().iter().find(|p|p.id==protocol.as_str()).unwrap().endpoint_protocol,Some(protocol));
    }
    assert!(!bytes().contains("rotated-fixture-key"));
    assert!(!bytes().contains("fixture-key"));
    let before=bytes();
    let invalid = NativeRoute { protocol:Some("not a protocol".into()), ..Default::default() };
    assert!(store.save_endpoint(Some("legacy"),"Bad",&legacy,Some(&invalid)).is_err());
    assert_eq!(bytes(),before);
}
