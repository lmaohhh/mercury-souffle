use super::*;
use axum::routing::get;

#[tokio::test]
async fn authorized_summary_crosses_owner_restart_without_an_inline_request() {
    check_summary_policy(Some(0), true).await;
    check_summary_policy(Some(100_000), true).await;
    check_summary_policy(None, true).await;
    check_summary_policy(None, false).await;
}

async fn check_summary_policy(budget: Option<u64>, enabled: bool) {
    let root = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    let mut settings = json!({"memory_provider":"off","mcp_tools":false});
    if !enabled { settings["compression"] = json!({"enabled":false}); }
    if let Some(cap) = budget {
        settings["prompt_cache_prices"] = json!([{"base_url":base,"model":"snapshot-fixture","input":1.0,
            "output":2.0,"cache_read":0.1,"write_5m":1.25,"prepare_summary_budget_micros":cap}]);
    }
    ProfileSettings::update(root.path(),settings.as_object().unwrap()).unwrap();
    let requests = Arc::new(Mutex::new(Vec::<Value>::new()));
    let app = Router::new()
        .route("/v1/models", get(|| async {
            Json(json!({"data":[{"id":"snapshot-fixture","context_length":32_000}]}))
        }))
        .route("/v1/chat/completions", post(|State(log): State<Arc<Mutex<Vec<Value>>>>,Json(body):Json<Value>| async move {
            let preparing = body["messages"][0]["content"].as_str().is_some_and(|text| text.starts_with("You compress"))
                && body.get("tools").is_none();
            let (text,prompt) = if preparing { ("Remember the red canoe",8500) } else { ("Complete",20000) };
            log.lock().unwrap().push(body);
            let reply = json!({"choices":[{"index":0,"delta":{"content":text},"finish_reason":"stop"}],
                "usage":{"prompt_tokens":prompt,"completion_tokens":4}});
            ([(header::CONTENT_TYPE,"text/event-stream")], format!("data: {reply}\n\ndata: [DONE]\n\n"))
        })).with_state(requests.clone());
    let server = tokio::spawn(axum::serve(listener, app).into_future());
    let launch = || launch_with_key(root.path(), &base, Some("fixture-key"));
    let mut process = launch();
    let owner = support::wait_for_owner(root.path(), Duration::from_secs(30)).await;
    let a = GatewayClient::new(ClientOptions::default());
    owner.connect(&a).await.unwrap();
    let id = a
        .request("session.create", json!({"source":"gui"}))
        .await
        .unwrap()["session_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let session = json!({"session_id":id});
    turn(&a, &id, "first", &"red canoe ".repeat(3400)).await;
    turn(&a, &id, "second", "recent prompt").await;
    if budget == Some(0) || !enabled {
        // Shut down cleanly before inspecting the log so a scheduled request
        // cannot race the assertion. Both foreground turns still completed.
        let usage = a.request("session.usage", session.clone()).await.unwrap();
        assert_eq!(usage["prepared_summaries"], 0, "{usage}");
        a.close();
        owner.stop().await.unwrap();
        process.0.wait().unwrap();
        assert_eq!(requests.lock().unwrap().len(), 2);
        server.abort();
        return;
    }
    // Usage is recorded before the worker publishes the summary. Stopping the owner
    // in between cancels that work and forces inline compression after restart.
    let mut usage = Value::Null;
    let mut saved = false;
    for _ in 0..100 {
        usage = a.request("session.usage", session.clone()).await.unwrap();
        if usage["prepared_summaries"] == 1 {
            let db = mercury_engine::db::open_current_read_only(root.path())
                .unwrap()
                .expect("the active profile has a database");
            saved = db
                .query_row(
                    "SELECT body IS NOT NULL FROM conversation_prepared_summaries WHERE conversation = ?1",
                    [format!("sessions/{id}")],
                    |row| row.get(0),
                )
                .unwrap();
            if saved {
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        saved,
        "prepared summary was not saved before restart: {usage}"
    );
    if budget.is_some() {
        assert_eq!(usage["prepared_summary_micros"], 8508, "{usage}");
        assert_eq!(requests.lock().unwrap()[2]["max_tokens"], 1024);
        assert_eq!(usage["unpriced_preparations"], 0);
    } else {
        assert_eq!(usage["unpriced_preparations"], 1);
        assert!(requests.lock().unwrap()[2].get("max_tokens").is_none());
    }
    assert_eq!(usage["compressions"], 0);
    assert_eq!(requests.lock().unwrap().len(), 3);
    a.close();
    owner.stop().await.unwrap();
    process.0.wait().unwrap();
    let _restarted = launch();
    let owner = support::wait_for_owner(root.path(), Duration::from_secs(30)).await;
    let b = GatewayClient::new(ClientOptions::default());
    owner.connect(&b).await.unwrap();
    b.request("session.resume", session.clone()).await.unwrap();
    let compressed = b
        .request("session.compress", session.clone())
        .await
        .unwrap();
    assert_eq!(compressed["status"], "compressed", "{compressed}");
    assert_eq!(
        requests.lock().unwrap().len(),
        3,
        "compression must reuse the prepared summary"
    );
    turn(&b, &id, "later", "Where are we?").await;
    let log = requests.lock().unwrap();
    let prompt = log[3]["messages"].to_string();
    assert!(prompt.contains("Remember the red canoe"));
    assert!(prompt.contains("recent prompt"));
    assert!(!prompt.contains("red canoe red canoe"));
    server.abort();
}
