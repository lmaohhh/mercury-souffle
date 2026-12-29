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
    let provider = Provider::new_with_options(Config { endpoint_protocol: Some(EndpointProtocol::Responses), model:"gpt-6.3-astra".into(), ..config("https://example.test/v1") }, GenerationOptions {
        reasoning_effort: Some(responses_reasoning::PERSISTENT_EFFORT.into()), ..Default::default()
    }).unwrap();
    assert!(!provider.persistent_turn(&[json!({"type":"function"})]));
    let chat = Provider::new(config("https://example.test/v1")).unwrap();
    assert_ne!(provider.continuation_route(), chat.continuation_route());
}

#[tokio::test]
async fn explicit_endpoint_protocol_uses_native_structured_adapter_and_optional_bearer() {
    let router = Router::new()
        .route("/v1/chat/completions", post(|headers:HeaderMap, Json(body):Json<Value>| async move {
            assert!(!headers.contains_key("authorization"));
            assert_eq!(body["response_format"]["json_schema"]["name"],"fixture");
            Json(json!({"choices":[{"finish_reason":"stop","message":{"content":"{\"ok\":true}"}}]}))
        }))
        .route("/v1/messages", post(|headers:HeaderMap, Json(body):Json<Value>| async move {
            assert!(!headers.contains_key("x-api-key"));
            assert_eq!(headers["anthropic-version"],"2023-06-01");
            assert_eq!(body["output_config"]["format"]["type"],"json_schema");
            Json(json!({"stop_reason":"end_turn","content":[{"type":"text","text":"{\"ok\":true}"}]}))
        }))
        .route("/v1/responses", post(|headers:HeaderMap, Json(body):Json<Value>| async move {
            assert!(!headers.contains_key("authorization"));
            assert!(!headers.contains_key("originator"));
            assert_eq!(body["text"]["format"]["name"],"fixture");
            assert!(body["input"].is_array());
            sse(concat!("data: {\"type\":\"response.output_text.delta\",\"delta\":\"{\\\"ok\\\":true}\"}\n\n",
                "data: {\"type\":\"response.completed\"}\n\n"))
        }));
    let (base,server)=serve(router).await;
    let schema=json!({"type":"object","properties":{"ok":{"type":"boolean"}},"required":["ok"],"additionalProperties":false});
    for protocol in EndpointProtocol::ALL {
        let provider=Provider::new(Config { endpoint_protocol:Some(protocol), ..config(&base) }).unwrap();
        assert_eq!(provider.complete_json("Return JSON.","Hello","fixture",&schema).await.unwrap(),json!({"ok":true}));
    }
    server.abort();
}

#[test]
fn unsupported_saved_controls_are_reported_without_mutation() {
    let mut config=config("https://example.test/v1");
    config.endpoint_protocol=Some(EndpointProtocol::Responses);
    let options=GenerationOptions { temperature:Some(0.5), fast:true, ..Default::default() };
    let before=serde_json::to_value(&options).unwrap();
    assert!(config.validate_endpoint_options(&options).unwrap_err().to_string().contains("temperature or fast"));
    assert_eq!(serde_json::to_value(&options).unwrap(),before);
    config.endpoint_protocol=Some(EndpointProtocol::Messages);
    let options=GenerationOptions { reasoning_effort:Some("high".into()), ..Default::default() };
    assert!(config.validate_endpoint_options(&options).unwrap_err().to_string().contains("reasoning"));
}

#[tokio::test]
async fn generic_responses_tool_round_replays_encrypted_reasoning_without_timing() {
    let bodies=Arc::new(std::sync::Mutex::new(Vec::<Value>::new()));
    let seen=bodies.clone();
    let router=Router::new().route("/v1/responses",post(move |Json(body):Json<Value>| {
        let mut requests=seen.lock().unwrap();
        requests.push(body);
        let first=requests.len()==1;
        async move {
            if first { sse(concat!(
                "data: {\"type\":\"response.output_item.done\",\"item\":{\"type\":\"reasoning\",\"encrypted_content\":\"fixture-sealed-reasoning\"}}\n\n",
                "data: {\"type\":\"response.output_item.done\",\"item\":{\"type\":\"function_call\",\"call_id\":\"call_fixture\",\"name\":\"lookup\",\"arguments\":\"{}\"}}\n\n",
                "data: {\"type\":\"response.completed\"}\n\n")) } else { sse(RESPONSES_TEXT) }
        }
    }));
    let (base,server)=serve(router).await;
    let provider=Provider::new(Config { endpoint_protocol:Some(EndpointProtocol::Responses),..config(&base) }).unwrap();
    let tools=vec![json!({"type":"function","function":{"name":"lookup","description":"Look up fixture","parameters":{"type":"object"}}})];
    let output=provider.stream_with_evidence(user_messages(),&tools,|_|Ok(())).await.unwrap();
    assert_eq!(output.calls[0].id,"call_fixture");
    let continuation=output.continuation.unwrap();
    let mut assistant=json!({"role":"assistant","content":"","tool_calls":[{"id":"call_fixture","type":"function","function":{"name":"lookup","arguments":"{}"}}]});
    responses_reasoning::attach(&mut assistant,&continuation.parts,true,false);
    let mut messages=user_messages();
    messages.extend([assistant,json!({"role":"tool","tool_call_id":"call_fixture","content":"found"})]);
    provider.stream_with_replay(messages,&tools,Some(&continuation.route),false,|_|Ok(())).await.unwrap();
    let bodies=bodies.lock().unwrap();
    assert_eq!(bodies.len(),2);
    assert_eq!(bodies[1]["include"],json!(["reasoning.encrypted_content"]));
    assert!(bodies[1]["input"].as_array().unwrap().iter().any(|item| item["encrypted_content"]=="fixture-sealed-reasoning"));
    assert!(bodies[1]["input"].as_array().unwrap().iter().any(|item| item["type"]=="function_call_output" && item["call_id"]=="call_fixture"));
    assert!(bodies[1].get("reasoning_deadline").is_none());
    server.abort();
}
