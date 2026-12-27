use super::*;
use axum::{
    Json, Router,
    response::sse::{Event, Sse},
    routing::post,
};
use std::{
    convert::Infallible,
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};

fn set_budget(profile: &Path, base_url: &str, budget: u64) {
    crate::settings::ProfileSettings::update(
        profile,
        serde_json::json!({
            "prompt_cache_prices": [{
                "base_url": base_url,
                "model": "m",
                "input": 1.0,
                "output": 2.0,
                "cache_read": 0.1,
                "write_5m": 1.25,
                "prepare_summary_budget_micros": budget
            }]
        })
        .as_object()
        .unwrap(),
    )
    .unwrap();
}

#[tokio::test]
async fn inline_summary_spending_limit_is_checked_before_send_and_before_acceptance() {
    let profile = tempfile::tempdir().unwrap();
    let session = profile.path().join("sessions/spending");
    std::fs::create_dir_all(&session).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
    let sent = Arc::new(AtomicUsize::new(0));
    let tighten = Arc::new(AtomicBool::new(false));
    let replies = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&sent);
    let tighten_request = Arc::clone(&tighten);
    let reply_log = Arc::clone(&replies);
    let settings_root = profile.path().to_owned();
    let settings_url = base_url.clone();
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |Json(body): Json<Value>| {
            seen.fetch_add(1, Ordering::SeqCst);
            reply_log.lock().unwrap().push(body);
            if tighten_request.swap(false, Ordering::SeqCst) {
                set_budget(&settings_root, &settings_url, 0);
            }
            let events = [
                serde_json::json!({
                    "choices":[{"index":0,"delta":{"content":"summary"},"finish_reason":"stop"}],
                    "usage":{"prompt_tokens":1200,"completion_tokens":2}
                })
                .to_string(),
                "[DONE]".to_owned(),
            ];
            async move {
                Sse::new(futures_util::stream::iter(
                    events.map(|data| Ok::<_, Infallible>(Event::default().data(data))),
                ))
            }
        }),
    );
    let provider = Provider::new(Config {
        base_url: base_url.clone(),
        model: "m".into(),
        api_key: String::new(),
        ..Default::default()
    })
    .unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    set_budget(profile.path(), &base_url, 1000);
    assert!(
        ask(&session, &provider, "", "old context", false, None)
            .await
            .is_err()
    );
    assert_eq!(
        sent.load(Ordering::SeqCst),
        0,
        "the conservative estimate rejects before dispatch"
    );

    set_budget(profile.path(), &base_url, 0);
    assert!(
        ask(&session, &provider, "", "old context", false, None)
            .await
            .is_err()
    );
    assert_eq!(sent.load(Ordering::SeqCst), 0, "zero forbids dispatch");

    set_budget(profile.path(), &base_url, 100_000);
    tighten.store(true, Ordering::SeqCst);
    assert!(
        ask(&session, &provider, "", "old context", false, None)
            .await
            .is_err()
    );
    assert_eq!(
        sent.load(Ordering::SeqCst),
        1,
        "one admitted request reached the route"
    );
    assert_eq!(replies.lock().unwrap()[0]["max_tokens"], 1024);
    server.abort();
}
