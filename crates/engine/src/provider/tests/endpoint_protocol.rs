//! Public configuration, durable identity and actual wire regressions. No private route mutation.
use super::*;
use crate::{EndpointProtocol, credentials::EndpointStore, models::{GenerationOptions, NativeRoute}};

#[test]
fn explicit_endpoint_protocol_normalizes_only_terminal_wire_suffixes() {
    for (choice, suffix) in [
        (EndpointProtocol::ChatCompletions, "/chat/completions"),
        (EndpointProtocol::Responses, "/responses"),
        (EndpointProtocol::Messages, "/messages"),
    ] {
        for (base, prefix) in [
            ("https://example.test", "/v1"),
            ("https://example.test/v1/", "/v1"),
            ("https://example.test/custom/v9", "/custom/v9"),
            ("https://example.test/custom/responses/", "/custom"),
            ("https://example.test/custom/messages", "/custom"),
            ("https://example.test/custom/chat/completions", "/custom"),
            ("https://example.test/responses", ""),
            ("http://[::1]:8000/messages", ""),
        ] {
            let config = Config { endpoint_protocol: Some(choice), ..config(base) };
            let preview = config.endpoint_route_preview(&GenerationOptions::default()).unwrap();
            assert_eq!(preview.protocol, choice);
            assert_eq!(preview.path, format!("{prefix}{suffix}"), "{base}");
            assert_eq!(config.base_url, base);
            assert!(!preview.managed);
        }
    }
    for base in ["http://example.test", "https://user:pass@example.test/v1", "https://example.test?key=x", "https://example.test/#secret"] {
        let config = Config { endpoint_protocol: Some(EndpointProtocol::Responses), ..config(base) };
        assert!(config.endpoint_route_preview(&GenerationOptions::default()).is_err());
    }
    assert!(serde_json::from_value::<EndpointProtocol>(json!("auto")).is_err());
    assert!(serde_json::from_value::<EndpointProtocol>(json!("unknown")).is_err());
}

#[test]
fn managed_endpoint_routes_ignore_generic_override_and_preserve_auto() {
    for (base, expected) in [
        ("https://chatgpt.com/backend-api/codex", "/backend-api/codex/responses"),
        ("https://api.minimax.io/anthropic", "/anthropic/v1/messages"),
    ] {
        let config = Config { api_key: String::new(), endpoint_protocol: Some(EndpointProtocol::ChatCompletions), ..config(base) };
        let preview = config.endpoint_route_preview(&GenerationOptions::default()).unwrap();
        assert!(preview.managed);
        assert_eq!(preview.path, expected);
    }
    let auto = config("https://example.test/v1");
    assert!(auto.endpoint_protocol.is_none());
    assert_eq!(auto.endpoint_route_preview(&GenerationOptions::default()).unwrap().path, "/v1/chat/completions");
    for base in [OPENAI, ANTHROPIC] {
        let keyed = Config { api_key: "fixture".into(), ..config(base) };
        assert!(keyed.endpoint_protocol_editable());
    }
}

#[tokio::test]
async fn saved_endpoint_protocol_drives_each_native_wire_and_catalog() {
    use axum::routing::get;
    let seen = Arc::new(std::sync::Mutex::new(Vec::<(String, HeaderMap, Value)>::new()));
    let mut router = Router::new();
    for (path, reply) in [("/custom/chat/completions", OPENAI_TOOLS), ("/custom/responses", RESPONSES_TEXT), ("/custom/messages", ANTHROPIC_TOOLS)] {
        let seen = seen.clone();
        router = router.route(path, post(move |headers: HeaderMap, Json(body): Json<Value>| {
            seen.lock().unwrap().push((path.into(), headers, body));
            async move { sse(reply) }
        }));
    }
    let catalog_seen = seen.clone();
    router = router.route("/custom/models", get(move |headers: HeaderMap, uri: axum::http::Uri| {
        catalog_seen.lock().unwrap().push((uri.to_string(), headers, Value::Null));
        async { Json(json!({"data":[{"id":"fixture-model"}]})) }
    }));
    let (base, server) = serve(router).await;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(".sealed-in-tests"), []).unwrap();
    let store = EndpointStore::open(dir.path()).unwrap();
    let opaque = NativeRoute { protocol: Some("vendor-future".into()), reasoning_field: Some("vendor_reasoning".into()), ..Default::default() };
    for choice in [EndpointProtocol::ChatCompletions, EndpointProtocol::Responses, EndpointProtocol::Messages] {
        let config = Config { endpoint_protocol: Some(choice), api_key: "fixture-key".into(), ..config(format!("{base}/custom/messages")) };
        store.save_with_route(choice.as_str(), "Same base/model", &config, &opaque).unwrap();
    }
    drop(store);
    let store = EndpointStore::open(dir.path()).unwrap();
    for choice in [EndpointProtocol::ChatCompletions, EndpointProtocol::Responses, EndpointProtocol::Messages] {
        let saved = store.config(choice.as_str()).unwrap();
        assert_eq!(saved.endpoint_protocol, Some(choice));
        assert_eq!(store.native_route(choice.as_str()).unwrap(), Some(opaque.clone()));
        let provider = Provider::new_with_options(saved.clone(), GenerationOptions { max_output_tokens: Some(321), ..Default::default() }).unwrap();
        let mut text = String::new();
        let calls = provider.stream(user_messages(), |delta| { text.push_str(delta); Ok(()) }).await.unwrap();
        assert!(!text.is_empty());
        if choice != EndpointProtocol::Responses { assert_eq!(calls.len(), 2); }
        let catalog = Provider::for_catalog(saved.clone()).unwrap();
        let requests = catalog.catalog_requests().unwrap();
        assert_eq!(requests.len(), 1);
        for request in requests { assert!(request.send().await.unwrap().status().is_success()); }
        store.clear_credential(choice.as_str()).unwrap();
        assert_eq!(store.config(choice.as_str()).unwrap().endpoint_protocol, Some(choice));
    }
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 6, "one inference and one catalog GET per choice");
    for (path, headers, body) in seen.iter() {
        assert!(!headers.contains_key("originator"));
        assert!(!headers.contains_key("chatgpt-account-id"));
        assert!(!headers.contains_key("x-openai-subagent"));
        if path == "/custom/messages" || (body.is_null() && headers.contains_key("x-api-key")) {
            assert_eq!(headers["x-api-key"], "fixture-key");
            assert_eq!(headers["anthropic-version"], "2023-06-01");
            assert!(!headers.contains_key("authorization"));
        } else {
            assert_eq!(headers["authorization"], "Bearer fixture-key");
        }
        match path.as_str() {
            "/custom/chat/completions" => { assert!(body["messages"].is_array()); assert_eq!(body["max_tokens"], 321); }
            "/custom/messages" => { assert!(body["tools"][0]["input_schema"].is_object()); assert_eq!(body["max_tokens"], 321); }
            "/custom/responses" => {
                assert!(body["input"].is_array()); assert!(body.get("messages").is_none());
                assert_eq!(body["store"], false); assert_eq!(body["max_output_tokens"], 321);
                assert_eq!(body["include"], json!(["reasoning.encrypted_content"]));
            }
            "/custom/models" => assert!(body.is_null()),
            _ => panic!("unexpected request {path}"),
        }
    }
    server.abort();
}

#[test]
fn explicit_generic_responses_never_enables_experimental_persistent_timing() {
    let provider = Provider::new_with_options(Config { endpoint_protocol: Some(EndpointProtocol::Responses), ..config("https://example.test/v1") }, GenerationOptions {
        reasoning_effort: Some(responses_reasoning::PERSISTENT_EFFORT.into()), ..Default::default()
    }).unwrap();
    assert!(!provider.persistent_turn(&[json!({"type":"function"})]));
    let chat = Provider::new(config("https://example.test/v1")).unwrap();
    assert_ne!(provider.continuation_route(), chat.continuation_route());
}
