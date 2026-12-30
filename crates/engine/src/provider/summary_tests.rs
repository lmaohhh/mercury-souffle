//! Synthetic loopback peers only. Record every route, including accidental catalog or fallback calls.
use super::*;
use axum::{Router, body::Bytes, http::HeaderMap};
use std::future::IntoFuture;

struct Seen {
    path: String,
    headers: HeaderMap,
    body: Value,
}

struct Peer {
    base: String,
    seen: Arc<Mutex<Vec<Seen>>>,
    task: tokio::task::JoinHandle<std::io::Result<()>>,
}

impl Drop for Peer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Peer {
    async fn serve(status: u16, events: String) -> Self {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        let app = Router::new().fallback(
            move |uri: axum::http::Uri, headers: HeaderMap, body: Bytes| {
                log.lock().unwrap().push(Seen {
                    path: uri.path().to_owned(),
                    headers,
                    body: serde_json::from_slice(&body).unwrap_or(Value::Null),
                });
                let events = events.clone();
                async move {
                    (
                        axum::http::StatusCode::from_u16(status).unwrap(),
                        [("content-type", "text/event-stream")],
                        events,
                    )
                }
            },
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/v1", listener.local_addr().unwrap());
        let task = tokio::spawn(axum::serve(listener, app).into_future());
        Self { base, seen, task }
    }

    fn config(&self) -> Config {
        Config {
            base_url: self.base.clone(),
            model: "selected".into(),
            ..Default::default()
        }
    }

    fn only_request(&self, path: &str) -> Seen {
        let mut log = self.seen.lock().unwrap();
        assert_eq!(log.len(), 1, "unexpected discovery, retry or fallback");
        let sent = log.pop().unwrap();
        assert_eq!(sent.path, path);
        assert_eq!(sent.body["model"], "selected");
        assert_eq!(sent.body["stream"], true);
        for field in [
            "tools",
            "tool_choice",
            "parallel_tool_calls",
            "context_management",
            "previous_response_id",
            "include",
        ] {
            assert!(sent.body.get(field).is_none(), "unexpected {field}");
        }
        sent
    }
}

fn prompt() -> [Value; 2] {
    [
        json!({"role":"system","content":"Summarize"}),
        json!({"role":"user","content":"record"}),
    ]
}

fn event(value: Value) -> String {
    format!("data: {value}\n\n")
}

fn chat(text: &str, finish: &str) -> String {
    let answer =
        event(json!({"choices":[{"index":0,"delta":{"content":text},"finish_reason":finish}]}));
    let usage = event(json!({"choices":[],"usage":{"prompt_tokens":51,"completion_tokens":7}}));
    format!("{answer}{usage}data: [DONE]\n\n")
}

fn responses() -> String {
    let delta = event(json!({"type":"response.output_text.delta","delta":"br"}));
    let done = event(json!({"type":"response.completed","response":{
        "status":"completed", "usage":{"input_tokens":51,"output_tokens":7},
        "output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":"brief"}]}]
    }}));
    delta + &done
}

fn successful((text, output): (String, ProviderOutput)) {
    assert_eq!(text, "brief");
    assert!(output.final_event && !output.truncated && output.maintenance_error.is_none());
    assert!(output.calls.is_empty() && output.response_items.is_empty());
    assert!(
        output.cache_body.is_none()
            && output.continuation.is_none()
            && output.replay_route.is_none()
    );
    let usage = output.usage.unwrap();
    assert_eq!((usage.prompt(), usage.output), (51, 7));
}

#[tokio::test]
async fn fresh_keyless_local_routes_keep_the_resolved_wire_and_do_not_invent_a_token_cap() {
    for responses_wire in [false, true] {
        let stream = if responses_wire {
            responses()
        } else {
            chat("brief", "stop")
        };
        let peer = Peer::serve(200, stream).await;
        let wire = responses_wire.then_some(cliproxyapi::Wire::CodexResponses);
        let provider = Provider::new(peer.config())
            .unwrap()
            .override_wire(wire)
            .unwrap();
        assert!(!provider.can_prepare_summary());
        let worker = provider.summary_worker().unwrap();
        assert_eq!(worker.route_identity(), provider.route_identity());
        let messages = prompt();
        // Require both an owned Send worker and a Send future for the background lane.
        let result = tokio::spawn(async move { worker.summarize_on_route(&messages, None).await })
            .await
            .unwrap()
            .unwrap();
        successful(result);
        let path = if responses_wire {
            "/v1/responses"
        } else {
            "/v1/chat/completions"
        };
        let request = peer.only_request(path);
        assert!(!request.headers.contains_key("authorization"));
        let body = request.body;
        for field in ["max_tokens", "max_completion_tokens", "max_output_tokens"] {
            assert!(body.get(field).is_none(), "unexpected {field}");
        }
        if responses_wire {
            assert_eq!(body["instructions"], "Summarize");
            assert_eq!(
                body["input"],
                json!([{"type":"message","role":"user","content":[{"type":"input_text","text":"record"}]}])
            );
            assert_eq!(body["store"], false);
        } else {
            assert_eq!(body["messages"], json!(prompt()));
        }
    }
}

#[tokio::test]
async fn capped_chat_uses_the_active_key_and_exact_completion_field_without_mutating_the_turn() {
    for reasoning in [false, true] {
        let peer = Peer::serve(200, chat("brief", "stop")).await;
        let options = crate::models::GenerationOptions {
            max_completion_tokens: reasoning,
            max_output_tokens: Some(4096),
            ..Default::default()
        };
        let provider = Provider::new_with_options(peer.config(), options).unwrap();
        provider.record_credential(&RequestCredential::borrowed("fixture-selected".into()));
        let worker = provider.summary_worker().unwrap();
        assert_eq!(worker.route_identity(), provider.route_identity());
        provider.record_credential(&RequestCredential::borrowed("fixture-next".into()));
        assert_ne!(worker.route_identity(), provider.route_identity());
        successful(
            worker
                .summarize_on_route(&prompt(), Some(127))
                .await
                .unwrap(),
        );
        let sent = peer.only_request("/v1/chat/completions");
        assert_eq!(sent.headers["authorization"], "Bearer fixture-selected");
        let field = if reasoning {
            "max_completion_tokens"
        } else {
            "max_tokens"
        };
        assert_eq!(sent.body[field], 127);
        assert_eq!(sent.body.get("max_tokens").is_some(), !reasoning);
        assert_eq!(sent.body.get("max_completion_tokens").is_some(), reasoning);
        assert_eq!(sent.body["stream_options"]["include_usage"], true);
        assert_eq!(provider.options().max_output_tokens, Some(4096));
        assert_eq!(provider.key(), "fixture-next");
    }
}

#[tokio::test]
async fn capped_native_responses_preserves_the_route_and_request_headers() {
    for (kind, path) in [
        (ProviderKind::CommandCode, "/v1/responses"),
        (ProviderKind::OpenCodeGo, "/v1/openai/v1/responses"),
    ] {
        let peer = Peer::serve(200, responses()).await;
        let config = Config {
            kind,
            api_key: "fixture-native".into(),
            ..peer.config()
        };
        let options = crate::models::GenerationOptions {
            api_protocol: Some("responses".into()),
            session_id: "fixture-session".into(),
            reasoning_effort: Some("high".into()),
            ..Default::default()
        };
        let provider = Provider::new_with_options(config, options).unwrap();
        let worker = provider.summary_worker().unwrap();
        successful(
            worker
                .summarize_on_route(&prompt(), Some(983))
                .await
                .unwrap(),
        );
        let sent = peer.only_request(path);
        assert_eq!(sent.headers["authorization"], "Bearer fixture-native");
        if kind == ProviderKind::CommandCode {
            assert_eq!(sent.headers["x-cmd-zdr"], "1");
        } else {
            assert_eq!(sent.headers["x-opencode-session"], "fixture-session");
        }
        assert_eq!(sent.body["max_output_tokens"], 983);
        assert!(sent.body.get("max_tokens").is_none());
        for field in [
            "tools",
            "tool_choice",
            "parallel_tool_calls",
            "context_management",
            "previous_response_id",
            "include",
        ] {
            assert!(sent.body.get(field).is_none(), "unexpected {field}");
        }
        assert_eq!(sent.body["reasoning"]["effort"], "high");
    }
}

#[tokio::test]
async fn messages_wire_preserves_system_and_user_roles_and_meters_the_final_usage() {
    let peer = Peer::serve(200, include_str!("fixtures/anthropic_text.sse").into()).await;
    let config = Config {
        base_url: format!("{}/messages", peer.base),
        ..peer.config()
    };
    let worker = Provider::new(config).unwrap().summary_worker().unwrap();
    let (text, output) = worker
        .summarize_on_route(&prompt(), Some(521))
        .await
        .unwrap();
    assert_eq!(text, "Hello 🌏");
    assert!(output.final_event && !output.truncated && output.maintenance_error.is_none());
    let usage = output.usage.unwrap();
    assert_eq!((usage.input, usage.output), (12, 4));
    let sent = peer.only_request("/v1/messages");
    for field in [
        "tools",
        "tool_choice",
        "parallel_tool_calls",
        "context_management",
        "previous_response_id",
        "include",
    ] {
        assert!(sent.body.get(field).is_none(), "unexpected {field}");
    }
    assert_eq!(sent.headers["anthropic-version"], "2023-06-01");
    assert_eq!(sent.body["system"][0]["text"], "Summarize");
    assert_eq!(sent.body["messages"][0]["role"], "user");
    assert_eq!(sent.body["messages"][0]["content"][0]["text"], "record");
    assert_eq!(sent.body["max_tokens"], 521);
}

#[tokio::test]
async fn invalid_budgets_do_not_send_and_transient_failures_do_not_repeat() {
    let peer = Peer::serve(503, "unavailable".into()).await;
    let options = crate::models::GenerationOptions {
        max_output_tokens: Some(300),
        ..Default::default()
    };
    let worker = Provider::new_with_options(peer.config(), options)
        .unwrap()
        .summary_worker()
        .unwrap();
    for invalid in [0, 301, u64::MAX] {
        assert!(
            worker
                .summarize_on_route(&prompt(), Some(invalid))
                .await
                .is_err()
        );
    }
    assert!(peer.seen.lock().unwrap().is_empty());
    assert!(
        worker
            .summarize_on_route(&prompt(), Some(300))
            .await
            .is_err()
    );
    assert_eq!(
        peer.only_request("/v1/chat/completions").body["max_tokens"],
        300
    );
}

#[tokio::test]
async fn new_byte_bound_counts_utf8_and_keeps_late_charges_even_when_text_is_discarded() {
    // Distinct four-byte scalars reach the byte cap without a repetition stop.
    let exact: String = (0x10000..0x20000)
        .map(|scalar| char::from_u32(scalar).unwrap())
        .collect();
    assert_eq!(exact.len(), 256 * 1024);
    for extra in ["", "!"] {
        let peer = Peer::serve(200, chat(&format!("{exact}{extra}"), "stop")).await;
        let worker = Provider::new(peer.config())
            .unwrap()
            .summary_worker()
            .unwrap();
        let (text, out) = worker.summarize_on_route(&prompt(), None).await.unwrap();
        assert_eq!(text, if extra.is_empty() { exact.as_str() } else { "" });
        assert_eq!(out.usage.unwrap().output, 7);
        assert_eq!(out.maintenance_error.is_some(), !extra.is_empty());
        peer.only_request("/v1/chat/completions");
    }
}

#[tokio::test]
async fn a_charged_but_nonfinal_truncated_filtered_or_tool_reply_is_never_a_summary() {
    let tool = event(
        json!({"choices":[{"index":0,"finish_reason":"tool_calls","delta":{
        "content":"bad", "tool_calls":[{"index":0,"id":"call","function":{"name":"f","arguments":"{}"}}]
    }}], "usage":{"prompt_tokens":51,"completion_tokens":7}}),
    ) + "data: [DONE]\n\n";
    for (stream, truncated, complete) in [
        (chat("bad", "length"), true, true),
        (chat("bad", "content_filter"), false, true),
        (
            chat("bad", "stop").replace("data: [DONE]\n\n", ""),
            false,
            false,
        ),
        (tool, false, true),
    ] {
        let peer = Peer::serve(200, stream).await;
        let worker = Provider::new(peer.config())
            .unwrap()
            .summary_worker()
            .unwrap();
        let (text, out) = worker
            .summarize_on_route(&prompt(), Some(50))
            .await
            .unwrap();
        assert!(text.is_empty());
        assert_eq!(out.truncated, truncated);
        assert_eq!(out.final_event, complete);
        assert!(truncated || !complete || !out.calls.is_empty() || out.maintenance_error.is_some());
        assert_eq!(out.usage.unwrap().output, 7);
        peer.only_request("/v1/chat/completions");
    }
}

#[tokio::test]
async fn responses_failure_and_incomplete_frames_preserve_the_bill_not_the_partial_text() {
    for kind in ["response.incomplete", "response.failed", "response.done"] {
        let delta = event(json!({"type":"response.output_text.delta","delta":"unsafe partial"}));
        let terminal = event(json!({"type":kind, "response":{
            "status":"incomplete","incomplete_details":{"reason":"max_output_tokens"},
            "usage":{"input_tokens":11,"output_tokens":97}
        }}));
        let peer = Peer::serve(200, delta + &terminal).await;
        let provider = Provider::new(peer.config())
            .unwrap()
            .override_wire(Some(cliproxyapi::Wire::CodexResponses))
            .unwrap();
        let worker = provider.summary_worker().unwrap();
        let (text, out) = worker
            .summarize_on_route(&prompt(), Some(97))
            .await
            .unwrap();
        assert!(text.is_empty());
        assert_eq!(out.usage.unwrap().output, 97);
        assert!(out.maintenance_error.is_some());
        if kind == "response.incomplete" {
            assert!(out.truncated);
        }
        assert_eq!(
            peer.only_request("/v1/responses").body["max_output_tokens"],
            97
        );
    }
}

#[tokio::test]
async fn inline_fallback_summaries_protect_both_routes_and_cannot_be_detached() {
    let peer = Peer::serve(200, chat("brief", "stop")).await;
    let provider = Provider::new(peer.config())
        .unwrap()
        .protect_fallback(vec!["previous-marker".into()]);
    provider.record_credential(&RequestCredential::borrowed("selected-marker".into()));
    let mut messages = prompt();
    messages[1]["content"] = json!("keep previous-marker and selected-marker");
    assert!(provider.summary_worker().is_none());
    successful(
        provider
            .summarize_on_route(&messages, Some(127))
            .await
            .unwrap(),
    );
    let sent = peer.only_request("/v1/chat/completions");
    assert_eq!(sent.body["max_tokens"], 127);
    assert_eq!(
        sent.body["messages"][1]["content"],
        "keep [REDACTED] and [REDACTED]"
    );
    assert_eq!(
        messages[1]["content"],
        "keep previous-marker and selected-marker"
    );
    assert!(provider.summary_worker().is_none());
}

#[test]
fn workers_reject_fallback_and_unverified_renewal_without_trying_to_change_grants() {
    let config = Config {
        base_url: "http://localhost:8123/v1".into(),
        model: "m".into(),
        ..Default::default()
    };
    let provider = Provider::new(config.clone())
        .unwrap()
        .protect_fallback(vec![]);
    assert!(provider.summary_worker().is_none());
    let provider = Provider::new(config)
        .unwrap()
        .with_renewal(Some(Arc::new(|| panic!("renewed"))));
    assert!(provider.summary_worker().is_none());
}

#[tokio::test]
async fn missing_over_cap_or_partial_usage_cannot_validate_a_priced_summary() {
    for usage in [
        Value::Null,
        json!({"prompt_tokens":4}),
        json!({"prompt_tokens":4,"completion_tokens":91}),
    ] {
        let stream = event(
            json!({"choices":[{"index":0,"delta":{"content":"unsafe"},"finish_reason":"stop"}], "usage":usage}),
        ) + "data: [DONE]\n\n";
        let peer = Peer::serve(200, stream).await;
        let worker = Provider::new(peer.config())
            .unwrap()
            .summary_worker()
            .unwrap();
        let (text, out) = worker
            .summarize_on_route(&prompt(), Some(90))
            .await
            .unwrap();
        assert!(text.is_empty() && out.maintenance_error.is_some());
        if usage["completion_tokens"] == 91 {
            assert_eq!(out.usage.unwrap().output, 91);
        }
        peer.only_request("/v1/chat/completions");
    }
}

#[tokio::test]
async fn uncapped_chat_does_not_require_a_meter_or_a_priced_plugin() {
    let stream =
        event(json!({"choices":[{"index":0,"delta":{"content":"ready"},"finish_reason":"stop"}]}))
            + "data: [DONE]\n\n";
    let peer = Peer::serve(200, stream).await;
    let worker = Provider::new(peer.config())
        .unwrap()
        .summary_worker()
        .unwrap();
    let (text, out) = worker.summarize_on_route(&prompt(), None).await.unwrap();
    assert_eq!(text, "ready");
    assert!(out.usage.is_none() && out.final_event && out.maintenance_error.is_none());
    peer.only_request("/v1/chat/completions");
}

#[tokio::test]
async fn grouped_responses_never_sends_the_source_or_default_key_to_the_billing_route() {
    let peer = Peer::serve(200, responses()).await;
    let mut settings = cliproxyapi::CliproxyApiOptions::default();
    settings.billing = Some(cliproxyapi::BillingGateway {
        base_url: peer.base.clone(),
        api_key: "fixture-default".into(),
    });
    settings.groups.insert(
        "alpha".into(),
        cliproxyapi::GroupOverride {
            models: vec!["selected".into()],
            billing_api_key: "fixture-group".into(),
            ..Default::default()
        },
    );
    let config = Config {
        kind: ProviderKind::CliProxyApi,
        api_key: "fixture-source".into(),
        cliproxyapi: Some(Arc::new(settings)),
        ..peer.config()
    };
    let catalog = Provider::for_catalog(config.clone()).unwrap();
    assert!(
        catalog.summary_worker().is_none(),
        "catalog lacks an inference credential"
    );
    let options = crate::models::GenerationOptions {
        provider_group: Some("alpha".into()),
        ..Default::default()
    };
    let mut provider = Provider::new_with_options(config, options)
        .unwrap()
        .override_wire(Some(cliproxyapi::Wire::CodexResponses))
        .unwrap();
    provider.cliproxyapi_route.context_length = Some(45_000);
    provider.cliproxyapi_route.max_output_tokens = Some(255);
    let worker = provider.summary_worker().unwrap();
    assert_eq!(worker.options.provider_group.as_deref(), Some("alpha"));
    assert_eq!(worker.model_context_length(), Some(45_000));
    assert_eq!(worker.route_identity(), provider.route_identity());
    assert!(
        worker
            .summarize_on_route(&prompt(), Some(256))
            .await
            .is_err()
    );
    assert!(peer.seen.lock().unwrap().is_empty());
    successful(
        worker
            .summarize_on_route(&prompt(), Some(255))
            .await
            .unwrap(),
    );
    let sent = peer.only_request("/v1/responses");
    assert_eq!(sent.headers["authorization"], "Bearer fixture-group");
    assert_eq!(sent.body["max_output_tokens"], 255);
}

#[tokio::test]
async fn provisional_usage_and_a_done_marker_cannot_validate_failed_or_unmetered_responses() {
    let pending = event(json!({"type":"response.created","response":{
        "usage":{"input_tokens":55,"output_tokens":0}
    }})) + &event(json!({"type":"response.output_text.delta","delta":"tentative"}));
    for end in [
        json!({"type":"response.completed","response":{"status":"completed"}}),
        json!({"type":"response.completed","response":{"status":"completed",
            "usage":{"input_tokens":55,"output_tokens":8},"output":[{"type":"message","status":"in_progress"}]}}),
        json!({"type":"response.done","status":"failed","usage":{"input_tokens":55,"output_tokens":8}}),
        json!({"type":"response.completed","response":{"status":"completed",
            "usage":{"input_tokens":55,"output_tokens":8},"output":[{"type":"message","status":"failed"}]}}),
    ] {
        let peer = Peer::serve(200, pending.clone() + &event(end.clone())).await;
        let provider = Provider::new(peer.config())
            .unwrap()
            .override_wire(Some(cliproxyapi::Wire::CodexResponses))
            .unwrap();
        let (text, out) = provider
            .summarize_on_route(&prompt(), Some(32))
            .await
            .unwrap();
        assert!(text.is_empty() && out.maintenance_error.is_some());
        if end["usage"].is_object() || end["response"]["usage"].is_object() {
            assert_eq!(out.usage.unwrap().output, 8);
        }
        peer.only_request("/v1/responses");
    }
}

#[tokio::test]
async fn messages_length_limit_is_discarded_but_its_running_usage_survives() {
    let events = include_str!("fixtures/anthropic_text.sse").replace("end_turn", "max_tokens");
    let peer = Peer::serve(200, events).await;
    let config = Config {
        base_url: format!("{}/messages", peer.base),
        ..peer.config()
    };
    let provider = Provider::new(config).unwrap();
    let (text, out) = provider.summarize_on_route(&prompt(), None).await.unwrap();
    assert!(text.is_empty() && out.final_event && out.truncated);
    assert_eq!(out.usage.unwrap().output, 4);
    let sent = peer.only_request("/v1/messages");
    assert!(sent.body.get("tools").is_none());
    assert!(sent.body.get("tool_choice").is_none());
    assert!(sent.body.get("parallel_tool_calls").is_none());
    assert!(sent.body.get("context_management").is_none());
    assert!(sent.body.get("previous_response_id").is_none());
    assert!(sent.body.get("include").is_none());
    assert!(sent.body.get("max_tokens").unwrap().as_u64().unwrap() > 8192);
}

#[tokio::test]
async fn a_detached_managed_grant_cannot_become_an_api_key_or_bypass_verification() {
    let peer = Peer::serve(200, chat("brief", "stop")).await;
    let config = Config {
        api_key: "fixture-managed".into(),
        ..peer.config()
    };
    let mut provider = Provider::new(config)
        .unwrap()
        .with_renewal(Some(Arc::new(|| panic!("renewed"))));
    provider.unresolved = Some(peer.config());
    provider.record_credential(&RequestCredential::managed(
        "fixture-managed".into(),
        "fixture-grant".into(),
        |_| panic!("changed credentials"),
    ));
    let worker = provider.summary_worker().unwrap();
    assert!(!provider.can_prepare_summary());
    assert!(!worker.can_prepare_summary());
    assert_eq!(worker.cooldown_identity(), provider.cooldown_identity());
    // This local fixture isn't an account authority: no grant can be verified.
    assert!(worker.summarize_on_route(&prompt(), None).await.is_err());
    assert!(peer.seen.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_refusal_is_not_summary_text_even_with_a_normal_stop() {
    let stream = event(
        json!({"choices":[{"index":0,"delta":{"refusal":"not a handoff"},"finish_reason":"stop"}]}),
    ) + &event(json!({"usage":{"prompt_tokens":53,"completion_tokens":5}}))
        + "data: [DONE]\n\n";
    let peer = Peer::serve(200, stream).await;
    let provider = Provider::new(peer.config()).unwrap();
    let (text, out) = provider
        .summarize_on_route(&prompt(), Some(128))
        .await
        .unwrap();
    assert!(text.is_empty() && out.maintenance_error.is_some());
    assert_eq!(out.usage.unwrap().output, 5);
    peer.only_request("/v1/chat/completions");
}
