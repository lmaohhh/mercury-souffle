use super::*;
use serde_json::json;

#[test]
fn a_call_only_reply_counts_as_one_not_as_each_parallel_call() {
    let group = json!({"role":"assistant","content":"", "tool_calls":[{"id":"a"},{"id":"b"}]});
    let rows = [
        json!({"role":"user"}),
        group,
        json!({"role":"tool","tool_call_id":"b"}),
        json!({"role":"tool","tool_call_id":"a"}),
        json!({"role":"assistant","content":"  "}),
    ];
    assert_eq!(assistant_rows(&rows), 1);
}

#[test]
fn response_refit_removes_only_the_projection_ack_and_preserves_the_active_tail() {
    let mut earlier = vec![
        json!({"role":"system","content":"ignored"}),
        json!({"role":"user","content":"saved summary"}),
        json!({"role":"assistant","content":"ack"}),
        json!({"role":"user","content":"active"}),
        json!({"role":"assistant"}),
    ];
    let messages = vec![
        json!({"role":"system","content":"pinned"}),
        json!({"role":"user","content":"old"}),
        json!({"role":"assistant","content":"real answer"}),
        json!({"role":"user","content":"active plus recall"}),
    ];
    let replay = refit(&mut earlier, &messages, 1, true, false).unwrap();
    assert_eq!(&replay[2..], &messages[3..]);
    assert_eq!(replay[0], messages[0]);
    assert_eq!(replay[1]["content"], "saved summary");
    assert_eq!(assistant_rows(&replay), 0);
    assert_eq!(assistant_rows(&messages), 1);
}
#[test]
fn refit_keeps_the_assembled_prompt_and_receipts_before_or_during_streaming() {
    let mut messages = vec![
        json!({"role":"system", "content":"pinned"}),
        json!({"role":"user", "content":"old"}),
        json!({"role":"assistant", "content":"answer"}),
        json!({"role":"user", "content":"next plus recall"}),
    ];
    let mut projected = vec![
        json!({"role":"system"}),
        json!({"role":"user", "content":"summary"}),
        json!({"role":"assistant", "content":"ack"}),
        json!({"role":"user", "content":"next"}),
    ];
    for entries in [0, 3] {
        if entries > 0 {
            let extra = [
                json!({"role":"assistant", "tool_calls":[{"id":"a"}]}),
                json!({"role":"tool", "tool_call_id":"a", "content":"receipt"}),
                json!({"role":"user", "content":"steer"}),
            ];
            messages.extend_from_slice(&extra);
            projected.extend_from_slice(&extra);
        }
        for streaming in [false, true] {
            let mut earlier = projected.clone();
            if streaming {
                earlier.push(json!({"role":"assistant", "content":""}));
            }
            let count = entries + usize::from(streaming);
            let fitted = refit(&mut earlier, &messages, count, false, false).unwrap();
            assert_eq!(fitted[0], messages[0]);
            assert_eq!(&fitted[1..3], &projected[1..3]);
            assert_eq!(&fitted[3..], &messages[3..]);
        }
    }
}

#[test]
fn no_progress_and_misaligned_tails_are_rejected() {
    let mut earlier = vec![
        json!({"role":"system"}),
        json!({"role":"user"}),
        json!({"role":"assistant","content":"ack"}),
        json!({"role":"user"}),
        json!({"role":"assistant"}),
    ];
    let rows = vec![json!({"role":"system"}), json!({"role":"user"})];
    assert!(refit(&mut earlier.clone(), &rows, 1, true, false).is_err());
    assert!(refit(&mut earlier, &rows, 5, true, false).is_err());
}
