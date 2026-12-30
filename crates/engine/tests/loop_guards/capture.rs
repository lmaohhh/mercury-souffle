use super::*;
use support::{Frame, reply, tool_reply};
use mercury_engine::{ConversationWriter, Entry, History, Status, ToolCall, Turn};
use mercury_engine::memory_capture::{CaptureBinding, CapturedEchoKind, PendingMemoryCapture};

const PREFIX: &str = "Accepted capture prefix 🧭.\n";
const REJECTED: &str = "REJECTED_CAPTURE_SUFFIX";

fn assert_capture_projection(capture: &PendingMemoryCapture, turn: &Turn) {
    let archive = capture.verified_rows(turn).unwrap();
    let assistant: Vec<_> = archive.iter().filter(|row| row.role == "assistant").collect();
    assert_eq!(assistant.len(), 1, "Archive must retain the useful assistant prefix");
    assert_eq!(assistant[0].message_uid, "generation-1-assistant-2");
    assert!(assistant[0].content.starts_with(PREFIX));
    assert!(!archive.iter().any(|row| row.content.contains(REJECTED)), "Archive leaked rejected raw suffix");
    let echo = capture.verified_echo(turn).unwrap();
    assert!(echo.iter().any(|event| event.kind == CapturedEchoKind::ModelRoundCompleted));
    assert!(!echo.iter().any(|event| event.content.contains(REJECTED)), "Echo leaked rejected raw suffix");
    assert!(echo.iter().any(|event| event.kind == CapturedEchoKind::ToolCall && event.correlation_id == "capture-safe" && event.content.contains("CAPTURE_SAFE_EFFECT")));
    assert!(echo.iter().any(|event| event.kind == CapturedEchoKind::ToolResult && event.correlation_id == "capture-safe" && event.succeeded));
}

// The Session case below must not install unfinished calls. Separately retain
// a synthetic raw call marker to make Echo's accepted-call projection observable.
// This copied fixture is never passed to Session/tool dispatch.
fn rejected_call_marker_roundtrip(source: &Turn, binding: &CaptureBinding) {
    let mut turn = source.clone();
    let Entry::Assistant {calls, ..} = &mut turn.entries[2] else { panic!("missing rejected fragment"); };
    calls.push(ToolCall {id:"capture-rejected".into(),name:"write_file".into(),arguments:json!({"path":"not-dispatched.txt","content":REJECTED}).to_string()});
    let mut control = turn.clone(); control.guards.guard_output = None;
    let admitted = PendingMemoryCapture::new(binding, "fixture-session", "echo-control", 1, 0, 100, 105, &control).unwrap();
    assert!(admitted.verified_echo(&control).unwrap().iter().any(|event| event.kind == CapturedEchoKind::ToolCall && event.correlation_id == "capture-rejected" && event.content.contains(REJECTED)), "unquarantined control must expose this exact Echo call marker");
    let capture = PendingMemoryCapture::new(binding, "fixture-session", "raw-call-marker", 1, 0, 100, 105, &turn).unwrap();
    let root = tempfile::tempdir().unwrap();
    let (writer, mut history): (_, History) = ConversationWriter::open(root.path()).unwrap();
    history.turns.push(turn.clone());
    writer.commit(Some(&history), &json!({"output_capture_fixture":capture})).unwrap();
    drop(writer);
    let (writer, reopened) = ConversationWriter::open(root.path()).unwrap();
    assert_eq!(reopened, history);
    assert!(matches!(&reopened.turns[0].entries[2], Entry::Assistant {calls, ..} if calls.iter().any(|call|call.id == "capture-rejected" && call.arguments.contains(REJECTED))));
    let stored: PendingMemoryCapture = serde_json::from_value(writer.authority().unwrap()["output_capture_fixture"].clone()).unwrap();
    assert_eq!(stored, capture);
    assert_capture_projection(&stored, &reopened.turns[0]);
    assert!(!stored.verified_echo(&reopened.turns[0]).unwrap().iter().any(|event| event.correlation_id == "capture-rejected"));
}

#[tokio::test]
async fn cancelled_suffix_stays_raw_but_never_enters_archive_or_echo_after_store_reopen() {
    let tail = format!("{REJECTED}: same rejected line.\n").repeat(80);
    let text = PREFIX.to_owned() + &tail;
    assert!((400..16_000).contains(&text.chars().count()));
    assert!(text.len() < 32_768, "fixture must stay below the native capture row limit");
    let body = format!("data: {}\n\n", json!({"choices":[{"index":0,"delta":{"content":text}}]}));
    let first = Frame::sse(tool_reply(Wire::Chat, &[("capture-safe", "write_file", json!({"path":"capture-safe.txt","content":"CAPTURE_SAFE_EFFECT"}))]));
    let script = Script::new(vec![first, Frame::sse(body).held(), Frame::sse(reply(Wire::Chat, "fresh after reopen", false, false))]);
    let peer = Peer::start(script.clone()).await;
    let root = tempfile::tempdir().unwrap(); profile(root.path());
    let mut session = Session::open(root.path()).unwrap();
    let cancel = CancellationToken::new(); let stop = cancel.clone();
    let (events, inbox) = async_channel::unbounded();
    let controller = async {
        while let Ok(event) = inbox.recv().await {
            if matches!(event, Event::Text(ref part) if part.ends_with(&tail)) { stop.cancel(); return; }
        }
        panic!("native Session never emitted the marker-bearing raw suffix");
    };
    let (result, ()) = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        tokio::join!(session.turn(config(&peer, Wire::Chat), "Synthetic capture source".into(), events, cancel), controller)
    }).await.expect("cancel capture deadline");
    result.unwrap();
    assert_eq!(script.sends(), 2);
    let raw = session.history().clone();
    let turn = &raw.turns[0];
    assert_eq!(turn.status, Status::Interrupted);
    let receipt = turn.guards.guard_output.as_ref().expect("interrupted sub-floor tail must be quarantined");
    assert_eq!(receipt.entry_index, 2);
    assert_eq!(receipt.replay_keep_bytes, Some(PREFIX.len()));
    assert!(matches!(&turn.entries[2], Entry::Assistant {text: saved, ..} if saved == &text));
    assert!(!serde_json::to_string(&turn.accepted_view()).unwrap().contains(REJECTED));
    assert_eq!(std::fs::read_to_string(session.workspace_root().join("capture-safe.txt")).unwrap(), "CAPTURE_SAFE_EFFECT");
    let binding = CaptureBinding {profile_id:"fixture-profile".into(),principal_id:"fixture-owner".into(),project_id:None,rel_id:"fixture-rel".into(),phy_id:"fixture-phy".into()};
    let capture = PendingMemoryCapture::new(&binding, "fixture-session", "fixture-admission", 1, 0, 100, 105, turn).unwrap();
    assert!(capture.archive_by_entry);
    let authority = json!({"output_capture_fixture":capture});
    let writer = session.writer();
    writer.commit(None, &authority).unwrap();
    drop(writer); drop(session);

    // This is the real native writer and receipt payload, not a JSON-only reopen.
    let (writer, reopened) = ConversationWriter::open(root.path()).unwrap();
    assert_eq!(reopened, raw, "raw marker-bearing history must stay byte-content equivalent");
    assert_eq!(writer.authority().as_ref(), Some(&authority));
    let stored: PendingMemoryCapture = serde_json::from_value(writer.authority().unwrap()["output_capture_fixture"].clone()).unwrap();
    assert_eq!(stored, capture);
    assert_capture_projection(&stored, &reopened.turns[0]);
    rejected_call_marker_roundtrip(&reopened.turns[0], &binding);
    let mut tampered = reopened.turns[0].clone(); tampered.prompt.push_str(" changed");
    assert!(stored.verified_rows(&tampered).is_err(), "projection must not bypass source verification");
    drop(writer);
    let mut resumed = Session::open(root.path()).unwrap();
    assert_eq!(resumed.history(), &raw);
    run(&mut resumed, config(&peer, Wire::Chat)).await;
    assert_eq!(script.sends(), 3);
    let requests = script.requests.lock().unwrap();
    let next = requests[2].to_string();
    assert!(next.contains("Accepted capture prefix"));
    assert!(!next.contains(REJECTED), "replay must use the same accepted projection as capture");
}
