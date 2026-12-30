use super::*;
use support::{Frame, tool_reply};
use mercury_engine::{Entry, Status, usage};

fn accepted_tool_response(text: &str) -> String {
    let content = format!("data: {}\n\n", json!({"choices":[{"index":0,"delta":{"content":text},"finish_reason":null}]}));
    let tool = tool_reply(Wire::Chat, &[("pending-after-complete", "mcp__blocked", json!({"body":"gated-native-tool"}))]);
    // Usage is a normal trailer before [DONE], not an invented post-cancel bill.
    content + &tool.replace("data: [DONE]\n\n", &format!("data: {}\n\ndata: [DONE]\n\n",json!({"choices":[],"usage":{"prompt_tokens":37,"completion_tokens":11}})))
}

#[tokio::test]
async fn completed_subfloor_repetition_remains_accepted_and_metered_once_when_tool_is_cancelled() {
    let text = "ACCEPTED_COMPLETED_RESPONSE same completed line.\n".repeat(80);
    assert!((400..16_000).contains(&text.chars().count()));
    let script = Script::new(vec![Frame::sse(accepted_tool_response(&text))]);
    let peer = Peer::start(script.clone()).await;
    let root = tempfile::tempdir().unwrap(); profile(root.path()); mcp(root.path(), &peer, false);
    let mut session = Session::open(root.path()).unwrap();
    let cancel = CancellationToken::new(); let stop = cancel.clone();
    let (events, inbox) = async_channel::unbounded();
    // Only cancel after a physical tools/call reaches the held MCP handler.
    let controller = async { script.started.notified().await; stop.cancel(); };
    let (result, ()) = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        tokio::join!(session.turn(config(&peer, Wire::Chat), "Completed response then cancel".into(), events, cancel), controller)
    }).await.expect("tool cancellation deadline");
    result.unwrap();
    assert_eq!(script.sends(), 1);
    assert_eq!(script.calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert!(script.effects.lock().unwrap().is_empty(), "tool must be gated, not completed");
    let turn = &session.history().turns[0];
    assert_eq!(turn.status, Status::Interrupted);
    assert!(turn.guards.guard_output.is_none(), "a settled response must not be rescanned at the interrupted floor");
    assert_eq!(turn.accepted_view().as_ref(), turn);
    let Entry::Assistant {text: accepted, calls, ..} = &turn.entries[0] else { panic!("missing completed assistant"); };
    assert_eq!(accepted, &text);
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].id, "pending-after-complete");
    assert_eq!(calls[0].name, "mcp__blocked");
    assert_eq!(serde_json::from_str::<serde_json::Value>(&calls[0].arguments).unwrap(), json!({"body":"gated-native-tool"}));
    let saved = usage::read(root.path()).unwrap();
    assert_eq!(saved.len(), 1, "completed attempt usage must not be copied into cancellation settlement");
    assert_eq!(saved[0].turn, 0);
    assert_eq!(saved[0].model, "guard-fixture");
    assert_eq!(saved[0].usage, usage::Usage {input:37,output:11,cache_read:0,cache_write:0});
    let emitted: Vec<_> = std::iter::from_fn(||inbox.try_recv().ok()).filter_map(|event| match event { Event::Usage(record) => Some(record), _ => None }).collect();
    assert_eq!(emitted, saved, "client and durable ledger must each see the bill once");
    let raw = session.history().clone(); drop(session); script.release.add_permits(1);
    let reopened = Session::open(root.path()).unwrap();
    assert_eq!(reopened.history(), &raw);
    assert_eq!(reopened.history().turns[0].accepted_view().as_ref(), &raw.turns[0]);
    assert_eq!(usage::read(root.path()).unwrap(), saved);
}
