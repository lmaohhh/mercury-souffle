//! Compatibility checks drive the real HTTP -> Mcp::exchange response path.
use super::*;
use axum::{Json, Router, http::StatusCode, response::IntoResponse, routing::post};
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

struct Endpoint {
    url: String,
    calls: Arc<AtomicUsize>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Endpoint {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn endpoint(answer: Value) -> Endpoint {
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let route = post(move |Json(request): Json<Value>| {
        let mut answer = answer.clone();
        let count = count.clone();
        async move {
            match request["method"].as_str().unwrap() {
                "initialize" => Json(json!({"jsonrpc":"2.0","id":request["id"],"result":{
                    "protocolVersion":"2025-06-18","capabilities":{"tools":{}}
                }})).into_response(),
                "notifications/initialized" => StatusCode::ACCEPTED.into_response(),
                "tools/list" => Json(json!({"jsonrpc":"2.0","id":request["id"],"result":{
                    "tools":[{"name":"echo","inputSchema":{"type":"object"}}]
                }})).into_response(),
                "tools/call" => {
                    count.fetch_add(1, SeqCst);
                    if answer.get("id") == Some(&json!("$REQUEST")) {
                        answer["id"] = request["id"].clone();
                    }
                    Json(answer).into_response()
                }
                method => panic!("unexpected test RPC {method}"),
            }
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    let task = tokio::spawn(async move {
        axum::serve(listener, Router::new().route("/mcp", route)).await.unwrap();
    });
    Endpoint { url, calls, task }
}

async fn connect(peer: &Endpoint) -> Mcp {
    Mcp::connect_http(&peer.url, None, vec![], "generic").await.unwrap()
}

#[tokio::test]
async fn explicit_null_scalars_arrays_and_opaque_objects_are_results() {
    // Scalar/null results are valid generic MCP values; CUA semantic validation is upstream.
    for expected in [
        Value::Null, json!(false), json!(17), json!(-2), json!("opaque λ\\\""),
        json!([]), json!([null, {"nested":[1,2]}]),
        json!({"error":{"code":-1},"result":null,"unknown":{"bytes":"opaque"}}),
    ] {
        let peer = endpoint(json!({"jsonrpc":"2.0","id":"$REQUEST","result":expected})).await;
        let mut client = connect(&peer).await;
        assert_eq!(client.call("generic__echo", &json!({})).await.unwrap(), expected);
        assert_eq!(peer.calls.load(SeqCst), 1);
        client.close().await;
    }
}

#[tokio::test]
async fn absent_result_is_not_changed_into_explicit_null() {
    let peer = endpoint(json!({"jsonrpc":"2.0","id":"$REQUEST"})).await;
    let mut client = connect(&peer).await;
    let error = client.call("generic__echo", &json!({})).await.unwrap_err();
    assert_eq!(error.to_string(), "Missing MCP result");
    assert_eq!(failure_kind(&error), crate::loop_guard::tools::OutcomeKind::UnknownEffect);
    assert_eq!(peer.calls.load(SeqCst), 1);
}

#[tokio::test]
async fn every_present_error_precedes_result_without_a_hosted_lease() {
    for (error, code) in [
        (json!({"code":-32017,"message":"owned error","data":{"rows":["x"]}}), "-32017"),
        (Value::Null, "null"), (json!(false), "null"), (json!("malformed"), "null"),
        (json!({}), "null"),
    ] {
        let peer = endpoint(json!({"jsonrpc":"2.0","id":"$REQUEST",
            "error":error,"result":{"must_not_escape":true}})).await;
        let mut client = connect(&peer).await;
        let failure = client.call("generic__echo", &json!({})).await.unwrap_err();
        assert_eq!(failure.to_string(), format!("MCP tools/call failed (code {code})"));
        assert!(!failure.is::<AcknowledgedError>());
        assert_eq!(peer.calls.load(SeqCst), 1);
    }
}

#[tokio::test]
async fn invalid_version_and_wrong_or_absent_ids_never_release_a_result() {
    for answer in [
        json!({"jsonrpc":"1.0","id":"$REQUEST","result":"wrong version"}),
        json!({"jsonrpc":"2.0","id":999,"result":"wrong id"}),
        json!({"jsonrpc":"2.0","id":"3","result":"string is not numeric id"}),
        json!({"jsonrpc":"2.0","result":"absent id"}),
    ] {
        let peer = endpoint(answer).await;
        let mut client = connect(&peer).await;
        let error = client.call("generic__echo", &json!({})).await.unwrap_err();
        assert_eq!(error.to_string(), "Mismatched MCP response");
        assert_eq!(peer.calls.load(SeqCst), 1);
    }
}

#[tokio::test]
async fn hosted_error_is_owned_and_acknowledged_but_ambiguous_envelopes_are_not() {
    let peer = endpoint(json!({"jsonrpc":"2.0","id":"$REQUEST",
        "error":{"code":-32602,"message":"refused","data":{"owned":["detail"]}}})).await;
    let mut client = connect(&peer).await;
    let cancel = crate::CancellationToken::new();
    let deadline = Some(chrono::Utc::now().timestamp_millis() + 30_000);
    let outcome = crate::hosted_effects::drive(deadline, &cancel, async {
        let error = client.call("generic__echo", &json!({})).await.unwrap_err();
        // Consuming the non-Copy error must retain its acknowledgement classification.
        let owned = error.downcast::<AcknowledgedError>().unwrap();
        assert_eq!(owned.0, "MCP tools/call failed (code -32602)");
        assert!(crate::hosted_effects::check().is_ok());
    }).await;
    assert_eq!(outcome.unwrap(), Some(()));
    assert_eq!(peer.calls.load(SeqCst), 1);

    for answer in [
        json!({"jsonrpc":"2.0","id":"$REQUEST","result":null,"error":{"code":-1,"message":"both"}}),
        json!({"jsonrpc":"2.0","id":"$REQUEST","error":null}),
        json!({"jsonrpc":"2.0","id":"$REQUEST","error":{"code":"bad","message":"wrong type"}}),
        json!({"jsonrpc":"2.0","id":"$REQUEST"}),
    ] {
        let peer = endpoint(answer).await;
        let mut client = connect(&peer).await;
        let outcome = crate::hosted_effects::drive(deadline, &cancel, async {
            let error = client.call("generic__echo", &json!({})).await.unwrap_err();
            assert_eq!(error.to_string(), "Missing or invalid MCP acknowledgement");
            assert!(!error.is::<AcknowledgedError>());
            assert!(crate::hosted_effects::check().is_err());
        }).await;
        assert_eq!(outcome.unwrap_err(), crate::HostedEffectUnconfirmed);
        assert_eq!(peer.calls.load(SeqCst), 1);
    }
}

#[tokio::test]
async fn explicit_null_is_an_acknowledged_generic_hosted_result() {
    let peer = endpoint(json!({"jsonrpc":"2.0","id":"$REQUEST","result":null})).await;
    let mut client = connect(&peer).await;
    let cancel = crate::CancellationToken::new();
    let deadline = Some(chrono::Utc::now().timestamp_millis() + 30_000);
    let outcome = crate::hosted_effects::drive(deadline, &cancel, async {
        assert_eq!(client.call("generic__echo", &json!({})).await.unwrap(), Value::Null);
        assert!(crate::hosted_effects::check().is_ok());
    }).await;
    assert_eq!(outcome.unwrap(), Some(()));
    assert_eq!(peer.calls.load(SeqCst), 1);
}


#[tokio::test]
async fn the_actual_json_http_body_bound_is_preserved_at_and_above_two_mib() {
    let overhead = serde_json::to_vec(&json!({"jsonrpc":"2.0","id":3,"result":""})).unwrap().len();
    for bytes in [2_097_152, 2_097_153] {
        let payload = "x".repeat(bytes - overhead);
        let expected = json!({"jsonrpc":"2.0","id":3,"result":payload});
        assert_eq!(serde_json::to_vec(&expected).unwrap().len(), bytes);
        let peer = endpoint(json!({"jsonrpc":"2.0","id":"$REQUEST","result":payload})).await;
        let mut client = connect(&peer).await;
        let result = client.call("generic__echo", &json!({})).await;
        if bytes == 2_097_152 {
            assert_eq!(result.unwrap(), expected["result"]);
        } else {
            assert_eq!(result.unwrap_err().to_string(), "MCP response too large");
        }
        assert_eq!(peer.calls.load(SeqCst), 1);
    }
}
