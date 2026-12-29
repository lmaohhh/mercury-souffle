use super::*;
use crate::EndpointProtocol;

#[tokio::test]
async fn credential_only_pool_never_switches_the_primary_wire() {
    let home=tempfile::tempdir().unwrap();
    let store=EndpointStore::open(&home.path().join("providers")).unwrap();
    let primary=Config { base_url:"http://127.0.0.1:1/v1".into(), model:"fixture".into(), endpoint_protocol:Some(EndpointProtocol::Responses), ..Default::default() };
    for (id,protocol) in [("chat",EndpointProtocol::ChatCompletions),("messages",EndpointProtocol::Messages)] {
        store.save(Some(id),id,&Config { endpoint_protocol:Some(protocol), api_key:"fixture-key".into(), ..primary.clone() }).unwrap();
    }
    let pool=CredentialPool { base_url:primary.base_url.clone(), model:primary.model.clone(), endpoints:vec!["chat".into(),"messages".into()] };
    let mut chain=Chain::new(primary,Default::default(),Vec::new());
    chain.use_pool(&pool);
    assert!(chain.next_member(home.path(),&mut HashSet::new()).await.is_none(),"mismatched wires are skipped before discovery or inference");
}
