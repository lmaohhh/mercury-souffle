use super::*;
use axum::{
    Json, Router,
    response::sse::{Event, Sse},
    routing::post,
};
use std::{convert::Infallible, sync::Arc};

fn turn(prompt: &str, reply: &str) -> Turn {
    Turn { guards: Default::default(),
        message_times: vec![],
        attachments: vec![],
        prompt: prompt.into(),
        context: String::new(),
        model: "m".into(),
        entries: vec![Entry::Assistant {
            continuation: None,
            text: reply.into(),
            calls: vec![],
        }],
        status: Status::Complete,
    }
}

#[test]
fn audio_context_counts_decoded_bytes_and_caps_long_recordings() {
    let clip = |length| {
        json!({
            "type": "input_audio",
            "input_audio": {"format": "mp3", "data": "A".repeat(length)}
        })
    };
    assert_eq!(tokens(&clip(4)), 1);
    // 400 base64 characters encode 300 bytes, or three audio tokens.
    assert_eq!(tokens(&clip(400)), 3);
    assert_eq!(tokens(&clip(1_600_400)), 12_000);
    let text = json!({"type": "text", "text": "A".repeat(400)});
    assert_eq!(tokens(&text), 105);
}

#[test]
fn a_turn_counts_its_prompt_context_and_entries() {
    let mut sized = turn("12345678", "");
    sized.context = "abcd".into();
    sized.entries = vec![Entry::User {
        text: "wxyz".into(),
    }];
    // 8 + 4 + 4 characters at four per token.
    assert_eq!(turn_tokens(&sized), 4);
}

#[test]
fn deepseek_windows_keep_the_family_fallback_after_specialized_models() {
    for model in ["deepseek-souffle", "deepseek-sol", "deepseek", "sol"] {
        assert_eq!(known_window(model), 1_048_576, "{model}");
    }
    for model in ["deepseek-reasoner", "deepseek-flash"] {
        assert_eq!(known_window(model), 1_000_000, "{model}");
    }
    assert_eq!(known_window("deepseek-other"), 1_048_576);
    assert_eq!(
        known_window("console"),
        DEFAULT_WINDOW,
        "the short alias is exact"
    );
}

#[test]
fn learned_provider_windows_override_deepseek_fallbacks() {
    let config = Config {
        base_url: "https://fixture.invalid/v1".into(),
        model: "deepseek-souffle".into(),
        ..Default::default()
    };
    WINDOWS.lock().unwrap().insert(window_key(&config), 65_536);
    assert_eq!(endpoint_window(&config), 65_536);
    assert_eq!(known_window(&config.model), 1_048_576);
}

async fn provider(reply: &'static str) -> (Provider, Arc<Mutex<Vec<Value>>>) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    let app = Router::new().route("/v1/chat/completions", post(move |Json(body): Json<Value>| {
        let log = log.clone();
        async move {
            log.lock().unwrap().push(body);
            let events = [
                json!({"choices":[{"index":0,"delta":{"content":reply},"finish_reason":"stop"}]}).to_string(),
                "[DONE]".into(),
            ];
            Sse::new(futures_util::stream::iter(events.map(|data| Ok::<_, Infallible>(Event::default().data(data)))))
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (
        Provider::new(Config {
            kind: Default::default(),
            commandcode_env_zdr: None, endpoint_protocol: None,
            cliproxyapi: None,
            base_url,
            model: "m".into(),
            api_key: String::new(),
        })
        .unwrap(),
        seen,
    )
}

#[test]
fn a_utility_route_keeps_the_provider_group_and_session() {
    let route = utility_route(
        Config::default(),
        models::GenerationOptions {
            provider_group: Some("team".into()),
            session_id: "ses_fixture".into(),
            ..Default::default()
        },
    );
    assert_eq!(route.group.as_deref(), Some("team"));
    assert_eq!(route.session_id, "ses_fixture");
}

#[tokio::test]
async fn a_utility_provider_keeps_the_provider_group() {
    let config = Config {
        kind: crate::provider::ProviderKind::OpenCodeGo,
        base_url: crate::provider::OPENCODE_GO.into(),
        model: "kimi-k3".into(),
        api_key: "go-fixture-key".into(),
        ..Default::default()
    };
    let provider = open_utility_route(ProviderRoute::new(config, Some("team".into())))
        .await
        .unwrap();
    assert_eq!(provider.options().provider_group.as_deref(), Some("team"));
}

#[tokio::test]
async fn oneshot_with_group_reports_a_provider_failure() {
    let config = Config {
        kind: crate::provider::ProviderKind::OpenCodeGo,
        base_url: "http://127.0.0.1:1/proxy".into(),
        model: "kimi-k3".into(),
        api_key: "go-fixture-key".into(),
        ..Default::default()
    };
    assert!(
        oneshot_with_group(config, "system", "input", None)
            .await
            .is_err()
    );
}

#[test]
fn attachments_count_toward_the_retained_context_and_reach_the_summary() {
    let dir = tempfile::tempdir().unwrap();
    let requirement = "important attachment detail ".repeat(4_500);
    let file = crate::attachment::Attachment::capture_bytes(
        dir.path(),
        "design.txt".into(),
        requirement.as_bytes(),
    )
    .unwrap();
    let mut history = History::default();
    history.turns.push(Turn { guards: Default::default(),
        attachments: vec![file],
        ..turn("summarize it", "ok")
    });
    let on_wire = crate::provider::messages(&history, dir.path()).unwrap();
    assert!(estimate(&on_wire, &[]) > 30_000);
    assert!(conversation_size(&history, &[]) > 30_000);
    assert_eq!(fold_through(&history, 1, 5_000), 1);
    let description = describe(&history.turns[0], dir.path()).unwrap();
    assert!(description.contains("design.txt"));
    assert!(description.contains(&requirement));
}

#[tokio::test]
async fn a_catalog_recovers_after_an_outage_and_windows_stay_endpoint_scoped() {
    use axum::{http::StatusCode, response::IntoResponse, routing::get};
    use std::sync::atomic::{AtomicBool, Ordering};
    let available = Arc::new(AtomicBool::new(false));
    let ready = available.clone();
    let app = Router::new().route("/v1/models", get(move || {
        let ok = ready.load(Ordering::SeqCst);
        async move {
            if ok { Json(json!({"data":[{"id":"same-id","context_length":4096},{"id":"deepseek-souffle","context_length":32768}]})).into_response() }
            else { StatusCode::SERVICE_UNAVAILABLE.into_response() }
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let config = Config {
        base_url: format!("http://{}/v1", listener.local_addr().unwrap()),
        model: "same-id".into(),
        api_key: String::new(),
        kind: Default::default(),
        commandcode_env_zdr: None, endpoint_protocol: None,
        cliproxyapi: None,
    };
    let souffle = Config {
        model: "deepseek-souffle".into(),
        ..config.clone()
    };
    let other = Config {
        base_url: "second-endpoint".into(),
        ..config.clone()
    };
    WINDOWS.lock().unwrap().insert(window_key(&other), 65_536);
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    assert_eq!(window(&config).await, DEFAULT_WINDOW);
    assert_eq!(window(&souffle).await, 1_048_576);
    available.store(true, Ordering::SeqCst);
    assert_eq!(window(&config).await, 4096);
    assert_eq!(window(&souffle).await, 32_768);
    assert_eq!(endpoint_window(&config), 4096);
    assert_eq!(endpoint_window(&souffle), 32_768);
    assert_eq!(endpoint_window(&other), 65_536);
    server.abort();
}

#[tokio::test]
async fn headroom_is_what_the_window_leaves_after_this_turn() {
    use axum::routing::get;
    let app = Router::new().route(
        "/v1/models",
        get(|| async { Json(json!({"data":[{"id":"headroom","context_length":40000}]})) }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let config = Config {
        base_url: format!("http://{}/v1", listener.local_addr().unwrap()),
        model: "headroom".into(),
        api_key: String::new(),
        kind: Default::default(),
        commandcode_env_zdr: None, endpoint_protocol: None,
        cliproxyapi: None,
    };
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let provider = Provider::new(config).unwrap();
    assert_eq!(
        headroom(&provider, 1_000),
        None,
        "an unmeasured window has no headroom to promise"
    );
    assert_eq!(budget(&provider, LOOKUP_FLOOR).await, 30_000);
    assert_eq!(
        headroom(&provider, 1_000),
        Some(29_000),
        "a quarter of the window is kept back for the reply"
    );
    assert_eq!(headroom(&provider, 30_000), Some(0));
    assert_eq!(
        headroom(&provider, 90_000),
        Some(0),
        "a parent past its budget never reports room"
    );
    server.abort();
}

#[tokio::test]
async fn older_turns_are_summarized_once_and_the_transcript_is_kept() {
    let (provider, seen) = provider("They chose port 8443.").await;
    let mut history = History::default();
    for n in 0..6 {
        history.turns.push(turn(
            &format!("question {n} {}", "x".repeat(4_000)),
            "answer",
        ));
    }
    history.turns.push(Turn {
        status: Status::Running,
        entries: vec![],
        ..turn("now", "")
    });
    assert!(
        compress(
            &mut history,
            6,
            &provider,
            8_000,
            false,
            Path::new("."),
            None
        )
        .await
        .unwrap()
    );
    assert_eq!(history.turns.len(), 7);
    let summary = history.active_summary().unwrap().clone();
    assert!(
        summary.through >= 3 && summary.through < 6,
        "{}",
        summary.through
    );
    assert_eq!(summary.text, "They chose port 8443.");
    let sent = crate::provider::messages(&history, Path::new(".")).unwrap();
    let text = serde_json::to_string(&sent).unwrap();
    assert!(
        text.contains("They chose port 8443.")
            && !text.contains("question 0")
            && text.contains("now")
    );
    // Nothing more to fold, so the cached prefix stays the same.
    let calls = seen.lock().unwrap().len();
    assert!(
        !compress(
            &mut history,
            6,
            &provider,
            8_000,
            false,
            Path::new("."),
            None
        )
        .await
        .unwrap()
    );
    assert_eq!(seen.lock().unwrap().len(), calls);
    // A chat rewound to before the summary's end uses its real turns again.
    history.rewind(1);
    assert!(history.active_summary().is_none());
    // It does not come back when the chat grows past the turns it covered.
    for n in 0..7 {
        history.turns.push(turn(&format!("later {n}"), "ok"));
    }
    assert!(history.active_summary().is_none());
}

#[tokio::test]
async fn the_end_of_a_long_turn_and_its_referenced_content_reach_the_summarizer() {
    let (provider, seen) = provider("summary").await;
    let mut history = History::default();
    let mut long = turn(
        &format!("{} use the final revision", "plan ".repeat(1200)),
        "start",
    );
    long.context = "Referenced NOTES.md: the release must support IPv6".into();
    for n in 0..12 {
        long.entries.push(Entry::Assistant {
            continuation: None,
            text: format!("step {n} {}", "x".repeat(100)),
            calls: vec![],
        });
    }
    long.entries.push(Entry::Assistant {
        continuation: None,
        text: "FINAL: ship on port 9000".into(),
        calls: vec![],
    });
    history.turns.push(long);
    history.turns.push(Turn {
        status: Status::Running,
        entries: vec![],
        ..turn("now", "")
    });
    assert!(
        compress(
            &mut history,
            1,
            &provider,
            2_000,
            false,
            Path::new("."),
            None
        )
        .await
        .unwrap()
    );
    let asked: String = seen
        .lock()
        .unwrap()
        .iter()
        .map(|body| body["messages"][1]["content"].as_str().unwrap().to_owned())
        .collect();
    assert!(asked.contains("use the final revision"));
    assert!(
        asked.contains("FINAL: ship on port 9000"),
        "the end of the turn was summarized"
    );
    assert!(
        asked.contains("must support IPv6"),
        "referenced content was summarized"
    );
}

#[test]
fn summary_dispatch_allowance_is_shared_and_capped_at_two() {
    let mut budget = SummaryDispatchBudget::default();
    assert!(budget.take());
    assert!(budget.take());
    assert!(!budget.take());
    assert!(!budget.take());
}

// Uses that module's real loopback `provider` and `turn` fixture helpers.
// Three pieces are required; the third must be rejected before HTTP dispatch.

#[tokio::test]
async fn turn_limit_third_summary_piece_is_not_sent_or_partially_committed() {
    let (provider, seen) = provider("A completed intermediate summary.").await;
    let mut history = History::default();
    history.turns = vec![
        turn(&format!("Older requirement {}", "x".repeat(40_000)), "Older completed answer"),
        Turn {
            status: Status::Running,
            entries: vec![],
            ..turn("CURRENT request must survive", "")
        },
    ];
    let before = history.clone();
    let session = tempfile::tempdir().unwrap();
    let mut allowance = SummaryDispatchBudget::default();
    // fold uses a 16,000-byte piece window at this budget; the older
    // description requires at least three pieces, with no attachments/DB.
    assert!(describe(&history.turns[0], session.path()).unwrap().len() > 32_000);
    let error = compress_for_turn_limit(
        &mut history, 1, &provider, 8_000, false, session.path(), &mut allowance,
    )
    .await
    .expect_err("turn-cap recovery cannot commit an incomplete range or deterministic fallback");
    assert!(format!("{error:#}").contains("Summary dispatch budget exhausted"));
    assert_eq!(allowance.used, 2);
    assert_eq!(seen.lock().unwrap().len(), 2, "no third physical POST");
    assert_eq!(history, before, "successful intermediate pieces are not a durable summary");
    assert!(!allowance.take(), "failure does not replenish the active-turn allowance");
}

#[tokio::test]
async fn turn_limit_compaction_commits_a_complete_shrinking_summary_and_preserves_the_active_tail()
{
    let (provider, seen) = provider("Earlier requirements were summarized.").await;
    let mut active = Turn {
        status: Status::Running,
        entries: vec![],
        ..turn("current request", "")
    };
    active.entries = vec![
        Entry::Assistant {
            continuation: None,
            text: String::new(),
            calls: vec![crate::history::ToolCall {
                id: "effect-call".into(),
                name: "mcp__effect".into(),
                arguments: "{}".into(),
            }],
        },
        Entry::Tool {
            id: "effect-call".into(),
            name: "mcp__effect".into(),
            approved: true,
            result: "effect completed once".into(),
            content: None,
        },
    ];
    let active_before = active.clone();
    let mut history = History::default();
    history.turns.push(turn(
        &format!("older requirement {}", "x".repeat(16_000)),
        "old answer",
    ));
    history.turns.push(active);
    let dir = tempfile::tempdir().unwrap();
    let mut dispatch_budget = SummaryDispatchBudget::default();

    assert!(
        compress_for_turn_limit(
            &mut history,
            1,
            &provider,
            8_000,
            false,
            dir.path(),
            &mut dispatch_budget,
        )
        .await
        .unwrap()
    );
    assert_eq!(
        history.turns[1], active_before,
        "the current user/tool tail is byte-for-byte retained"
    );
    let summary = history.active_summary().unwrap();
    assert_eq!(summary.through, 1);
    assert_eq!(summary.text, "Earlier requirements were summarized.");
    assert_eq!(seen.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn turn_limit_compaction_rejects_truncated_summary_without_mutating_history() {
    let seen = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let observed = seen.clone();
    let app = Router::new().route("/v1/chat/completions", post(move || {
        observed.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        async {
            let events = [
                json!({"choices":[{"index":0,"delta":{"content":"partial summary"},"finish_reason":"length"}]}).to_string(),
                "[DONE]".to_owned(),
            ];
            Sse::new(futures_util::stream::iter(events.map(|data| Ok::<_, Infallible>(Event::default().data(data)))))
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let provider = Provider::new(Config {
        kind: Default::default(),
        commandcode_env_zdr: None, endpoint_protocol: None,
        cliproxyapi: None,
        base_url,
        model: "m".into(),
        api_key: String::new(),
    })
    .unwrap();
    let mut active = Turn {
        status: Status::Running,
        entries: vec![],
        ..turn("current request", "")
    };
    active.entries.push(Entry::Tool {
        id: "effect-call".into(),
        name: "mcp__effect".into(),
        approved: true,
        result: "effect completed once".into(),
        content: None,
    });
    let mut history = History::default();
    history.turns.push(turn(
        &format!("older requirement {}", "x".repeat(16_000)),
        "old answer",
    ));
    history.turns.push(active);
    let before = history.clone();
    let dir = tempfile::tempdir().unwrap();
    let mut dispatch_budget = SummaryDispatchBudget::default();

    assert!(
        compress_for_turn_limit(
            &mut history,
            1,
            &provider,
            8_000,
            false,
            dir.path(),
            &mut dispatch_budget,
        )
        .await
        .is_err()
    );
    assert_eq!(
        history, before,
        "an incomplete response cannot be committed as a summary"
    );
    assert_eq!(seen.load(std::sync::atomic::Ordering::SeqCst), 1);
}

#[tokio::test]
async fn turn_limit_compaction_requires_a_final_event_and_restores_history() {
    let app = Router::new().route("/v1/chat/completions", post(|| async {
        let events = [
            json!({"choices":[{"index":0,"delta":{"content":"not complete"},"finish_reason":"stop"}]}).to_string(),
        ];
        Sse::new(futures_util::stream::iter(events.map(|data| Ok::<_, Infallible>(Event::default().data(data)))))
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let provider = Provider::new(Config {
        kind: Default::default(),
        commandcode_env_zdr: None, endpoint_protocol: None,
        cliproxyapi: None,
        base_url,
        model: "m".into(),
        api_key: String::new(),
    })
    .unwrap();
    let mut history = History::default();
    history.turns.push(turn(
        &format!("older requirement {}", "x".repeat(16_000)),
        "old answer",
    ));
    history.turns.push(Turn {
        status: Status::Running,
        entries: vec![],
        ..turn("current request", "")
    });
    let before = history.clone();
    let dir = tempfile::tempdir().unwrap();
    let mut dispatch_budget = SummaryDispatchBudget::default();

    assert!(
        compress_for_turn_limit(
            &mut history,
            1,
            &provider,
            8_000,
            false,
            dir.path(),
            &mut dispatch_budget,
        )
        .await
        .is_err()
    );
    assert_eq!(
        history, before,
        "a finish reason without the final stream event is rejected"
    );
}

#[tokio::test]
async fn a_failing_summarizer_does_not_stop_the_chat() {
    let provider = Provider::new(Config {
        kind: Default::default(),
        commandcode_env_zdr: None, endpoint_protocol: None,
        cliproxyapi: None,
        base_url: "http://127.0.0.1:1/v1".into(),
        model: "m".into(),
        api_key: String::new(),
    })
    .unwrap();
    let mut history = History::default();
    history.turns.push(turn(
        &format!("remember the red door {}", "x".repeat(9_000)),
        "noted",
    ));
    history.turns.push(Turn {
        status: Status::Running,
        entries: vec![],
        ..turn("now", "")
    });
    assert!(
        compress(
            &mut history,
            1,
            &provider,
            2_000,
            false,
            Path::new("."),
            None
        )
        .await
        .unwrap()
    );
    assert!(
        history
            .active_summary()
            .unwrap()
            .text
            .contains("remember the red door")
    );
}

#[test]
fn oversized_tool_results_are_shortened_oldest_first() {
    let big = "y".repeat(8_000);
    let mut messages = vec![
        json!({"role":"user","content":"go"}),
        json!({"role":"tool","tool_call_id":"a","content":big}),
        json!({"role":"tool","tool_call_id":"b","content":big}),
        json!({"role":"assistant","content":""}),
        json!({"role":"tool","tool_call_id":"c","content":big}),
    ];
    shorten_tool_results(&mut messages, &[], 4_500);
    assert!(messages[1]["content"].as_str().unwrap().ends_with(OMITTED));
    assert_eq!(messages[2]["content"].as_str().unwrap().len(), 8_000);
    assert_eq!(messages[4]["content"].as_str().unwrap().len(), 8_000);
    let image = json!({"role":"user","content":[{"type":"image_url","image_url":{"url":format!("data:image/png;base64,{}", "A".repeat(400_000))}}]});
    assert!(estimate(&[image], &[]) < 3_000);
}

#[test]
fn recognizes_provider_overflow_errors() {
    for text in [
        "This model's maximum context length is 8192 tokens",
        "prompt is too long: 210000 tokens > 200000 maximum",
        "context_length_exceeded",
    ] {
        assert!(is_overflow(&anyhow::anyhow!("{text}")), "{text}");
    }
    assert!(!is_overflow(&anyhow::anyhow!(
        "Could not reach model provider"
    )));
}

#[test]
fn a_body_cap_shrinks_the_request_without_relearning_the_window() {
    let provider = Provider::new(Config {
        kind: Default::default(),
        commandcode_env_zdr: None, endpoint_protocol: None,
        cliproxyapi: None,
        base_url: "http://127.0.0.1:1/v1".into(),
        model: "body-cap-fixture".into(),
        api_key: String::new(),
    })
    .unwrap();
    let key = route_window_key(&provider);
    WINDOWS.lock().unwrap().insert(key.clone(), 1_000_000);
    let bytes = crate::provider::provider_error(&json!({
        "status":400, "error":{"message":"Request body too large"}
    }));
    assert!(is_overflow(&bytes));
    assert_eq!(overflow_budget(&provider, 400_000, &bytes), 300_000);
    assert_eq!(overflow_budget(&provider, 1_200_000, &bytes), 562_500);
    assert_eq!(overflow_budget(&provider, 800, &bytes), 1_024);
    let coded = crate::provider::provider_error(&json!({
        "status":400, "error":{"code":"request_too_large","message":"Request too large"}
    }));
    assert_eq!(overflow_budget(&provider, 400_000, &coded), 300_000);
    assert_eq!(WINDOWS.lock().unwrap().get(&key).copied(), Some(1_000_000));

    let tokens = crate::provider::provider_error(&json!({
        "status":413, "error":{"message":"This model's maximum context length is 8192 tokens"}
    }));
    assert!(is_overflow(&tokens));
    assert_eq!(overflow_budget(&provider, 400_000, &tokens), 240_000);
    assert_eq!(WINDOWS.lock().unwrap().remove(&key), Some(320_000));
}

#[tokio::test]
async fn oneshot_honors_the_supplied_native_route_and_session() {
    use axum::http::HeaderMap;
    let seen = Arc::new(Mutex::new(Vec::new()));
    let capture = seen.clone();
    let app = Router::new().route("/openai/v1/responses", post(move |headers: HeaderMap, Json(_body): Json<Value>| {
        let capture = capture.clone();
        async move {
            capture.lock().unwrap().push((
                headers.get("authorization").and_then(|value| value.to_str().ok()).map(str::to_owned),
                headers.get("x-opencode-session").and_then(|value| value.to_str().ok()).map(str::to_owned),
            ));
            let events = [
                json!({"type":"response.output_text.delta","delta":"answer"}).to_string(),
                json!({"type":"response.completed","response":{"output":[{"type":"message","content":[{"type":"output_text","text":"answer"}]}]}}).to_string(),
            ];
            Sse::new(futures_util::stream::iter(events.map(|data| Ok::<_, Infallible>(Event::default().data(data)))))
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let config = Config {
        kind: crate::provider::ProviderKind::OpenCodeGo,
        commandcode_env_zdr: None, endpoint_protocol: None,
        cliproxyapi: None,
        base_url: format!("http://{}", listener.local_addr().unwrap()),
        model: "gpt-6-luna".into(),
        api_key: "go-fixture-key".into(),
    };
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let text = oneshot_with_options(
        config,
        "Answer briefly.",
        "hello",
        crate::models::GenerationOptions {
            api_protocol: Some("responses".into()),
            session_id: "ses_fixture".into(),
            ..Default::default()
        },
        None,
    )
    .await
    .unwrap();
    assert_eq!(text, "answer");
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].0.as_deref(), Some("Bearer go-fixture-key"));
    assert_eq!(seen[0].1.as_deref(), Some("ses_fixture"));
    drop(seen);
    server.abort();
}

#[tokio::test]
async fn compaction_sends_the_same_conversation_session_as_the_chat() {
    use axum::http::HeaderMap;
    let root = tempfile::tempdir().unwrap();
    let profile = root.path().join("profile");
    let directory = root.path().join("conversation");
    std::fs::create_dir_all(&profile).unwrap();
    std::fs::create_dir_all(&directory).unwrap();
    let session = crate::Session::open_for_profile(&directory, None, &profile).unwrap();

    let seen = Arc::new(Mutex::new(Vec::new()));
    let capture = seen.clone();
    let app = Router::new().route("/openai/v1/responses", post(move |headers: HeaderMap, Json(body): Json<Value>| {
        let capture = capture.clone();
        async move {
            capture.lock().unwrap().push((
                body["input"].to_string(),
                headers.get("x-opencode-session").and_then(|value| value.to_str().ok()).map(str::to_owned),
            ));
            let events = [
                json!({"type":"response.output_text.delta","delta":"summary"}).to_string(),
                json!({"type":"response.completed","response":{"output":[{"type":"message","content":[{"type":"output_text","text":"summary"}]}]}}).to_string(),
            ];
            Sse::new(futures_util::stream::iter(events.map(|data| Ok::<_, Infallible>(Event::default().data(data)))))
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let config = Config {
        kind: crate::provider::ProviderKind::OpenCodeGo,
        commandcode_env_zdr: None, endpoint_protocol: None,
        cliproxyapi: None,
        base_url: format!("http://{}", listener.local_addr().unwrap()),
        model: "m".into(),
        api_key: "go-fixture-key".into(),
    };
    // The public helper has no options bag: it must recover this saved route.
    let store = crate::credentials::EndpointStore::open(&profile.join("providers")).unwrap();
    let saved = store.save(None, "Go", &config).unwrap();
    store
        .set_route(
            &saved.id,
            Some(&crate::models::NativeRoute {
                protocol: Some("responses".into()),
                ..Default::default()
            }),
        )
        .unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let mut history = History::default();
    for n in 0..6 {
        history.turns.push(turn(
            &format!("question {n} {}", "x".repeat(4_000)),
            "answer",
        ));
    }
    history.turns.push(Turn {
        status: Status::Running,
        entries: vec![],
        ..turn("now", "")
    });
    assert!(
        compress_history_with_group(&mut history, config, &profile, &directory, None)
            .await
            .unwrap()
    );

    let expected = session.opencode_session_id();
    let seen = seen.lock().unwrap();
    assert!(!seen.is_empty(), "the summarizer was called");
    assert!(
        seen.iter()
            .all(|(_, session)| session.as_deref() == Some(expected.as_str())),
        "compaction must reuse the chat's x-opencode-session"
    );
    assert_ne!(
        expected,
        crate::provider::opencode_conversation_session(
            &profile,
            &root.path().join("another-conversation")
        )
    );
    drop(seen);
    server.abort();
}
