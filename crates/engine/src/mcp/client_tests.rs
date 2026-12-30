use super::*;
use crate::{
    connector::{client_servers, snapshot_surface},
    settings::ProfileSettings,
};
use std::sync::atomic::{AtomicBool, Ordering};

fn fixture(active: &Arc<AtomicBool>) -> ClientMcp {
    let enabled = active.clone();
    ClientMcp {
        name: "docs".into(),
        fingerprint: "fixture".into(),
        active: Arc::new(move || enabled.load(Ordering::SeqCst)),
        send: Arc::new(|method, params| {
            Box::pin(async move {
                Ok(match method.as_str() {
                    "tools/list" => {
                        json!({"tools":[{"name":"read","inputSchema":{"type":"object"}}]})
                    }
                    "tools/call" => json!({"args":params["arguments"],"name":params["name"]}),
                    _ => panic!("unexpected client call"),
                })
            })
        }),
    }
}

#[tokio::test]
async fn a_client_grant_is_bound_to_one_native_turn_and_profile() -> Result<()> {
    let home = Path::new("profile");
    let active = Arc::new(AtomicBool::new(true));
    let client = fixture(&active);
    assert_eq!(snapshot_surface("native", &[]), "native");
    assert_eq!(
        snapshot_surface("native", std::slice::from_ref(&client)),
        "native-client-mcp"
    );
    for flags in [(false, true), (true, false)] {
        assert!(
            client_servers(std::slice::from_ref(&client), home, flags.0, flags.1)
                .await
                .is_err()
        );
    }
    assert!(
        client_servers(&[client.clone(), client.clone()], home, true, true)
            .await
            .is_err()
    );
    assert!(client.exchange("resources/read", json!({})).await.is_err());
    let mut servers = client_servers(&[client], home, true, true).await?;
    let server = &mut servers[0];
    let name = "client_docs__read";
    assert_eq!(server.owner(), Some("client-mcp:docs:fixture"));
    let mut settings = ProfileSettings::default();
    settings.mcp_tools = true;
    assert!(server.current(home, &settings));
    assert!(!server.current(Path::new("other"), &settings));
    assert_eq!(server.model_specs()[0]["function"]["name"], name);
    assert_eq!(
        server.call(name, &json!({"id":7})).await?,
        json!({"name":"read","args":{"id":7}})
    );
    server.refresh_tools().await?;
    settings.mcp_tools = false;
    assert!(!server.current(home, &settings));
    active.store(false, Ordering::SeqCst);
    settings.mcp_tools = true;
    assert!(!server.current(home, &settings));
    assert!(server.call(name, &json!({})).await.is_err());
    assert!(server.refresh_tools().await.is_err());
    Ok(())
}

#[tokio::test]
async fn a_reply_after_revocation_is_discarded() {
    let active = Arc::new(AtomicBool::new(true));
    let mut client = fixture(&active);
    client.send = Arc::new(move |_, _| {
        active.store(false, Ordering::SeqCst);
        Box::pin(async { Ok(json!({})) })
    });
    assert!(client.exchange("tools/list", json!({})).await.is_err());
}

#[tokio::test]
async fn client_results_are_not_reinterpreted_as_json_rpc_envelopes() {
    for expected in [Value::Null, json!(false), json!([1,null]), json!({
        "jsonrpc":"not-a-wire-envelope","id":"opaque","error":{"code":-1},"result":null
    })] {
        let active = Arc::new(AtomicBool::new(true));
        let mut client = fixture(&active);
        let mut server = client.connect(Path::new("profile")).await.unwrap();
        let value = expected.clone();
        client.send = Arc::new(move |_, _| {
            let value = value.clone();
            Box::pin(async move { Ok(value) })
        });
        server.transport = Transport::Client(client);
        assert_eq!(server.call("client_docs__read", &json!({})).await.unwrap(), expected);
    }
}

#[derive(Debug)]
struct OwnedClientFailure(String);

impl std::fmt::Display for OwnedClientFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for OwnedClientFailure {}

#[tokio::test]
async fn a_client_non_copy_error_keeps_its_identity() {
    let active = Arc::new(AtomicBool::new(true));
    let mut client = fixture(&active);
    let mut server = client.connect(Path::new("profile")).await.unwrap();
    let error = OwnedClientFailure("one owned failure".into());
    let allocation = error.0.as_ptr() as usize;
    let pending = std::sync::Mutex::new(Some(error));
    client.send = Arc::new(move |_, _| {
        let error = pending.lock().unwrap().take().expect("one physical dispatch");
        Box::pin(async move { Err(anyhow::Error::new(error)) })
    });
    server.transport = Transport::Client(client);
    let error = server.call("client_docs__read", &json!({})).await.unwrap_err();
    let owned = error.downcast::<OwnedClientFailure>().unwrap();
    assert_eq!(owned.0, "one owned failure");
    assert_eq!(owned.0.as_ptr() as usize, allocation);
}
