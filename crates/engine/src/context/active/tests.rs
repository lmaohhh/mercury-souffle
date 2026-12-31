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

#[test]
fn turn_limit_sync_phased_prior_answer_allows_refit() {
    let messages = vec![
        json!({"role":"system","content":"pinned"}),
        json!({"role":"user","content":"old question"}),
        json!({"role":"assistant","content":[
            {"type":"text","text":"prior answer","phase":"final_answer"}
        ],"_responses_reasoning_order":[
            {"kind":"message","bytes":12,"phase":"final_answer"}
        ]}),
        json!({"role":"user","content":"CURRENT plus recall"}),
    ];
    let summary = json!({"role":"user","content":"saved summary"});
    let mut earlier = vec![
        json!({"role":"system","content":"projection system"}),
        summary.clone(),
        json!({"role":"assistant","content":"synthetic acknowledgement"}),
        json!({"role":"user","content":"projection prompt"}),
        json!({"role":"assistant","content":""}),
    ];
    let fitted = refit(&mut earlier, &messages, 1, true, false).unwrap();
    assert_eq!(fitted, vec![messages[0].clone(), summary, messages[3].clone()]);
    assert_eq!(assistant_rows(&messages), 1);
    assert_eq!(assistant_rows(&fitted), 0);
}

#[test]
fn turn_limit_sync_counts_supported_text_and_call_rows_once() {
    // These are literal row-count expectations, not serializer-item counts:
    // one row can carry two phases and several parallel calls.
    for (row, expected) in [
        (json!({"role":"assistant","content":"answer"}), 1),
        (json!({"role":"assistant","content":[
            {"type":"text","text":"Checking.","phase":"commentary"},
            {"type":"text","text":"Done.","phase":"final_answer"}
        ]}), 1),
        (json!({"role":"assistant","content":[
            {"type":"text","text":"unmarked suffix"}
        ]}), 1),
        (json!({"role":"assistant","content":[
            {"type":"text","text":"Checking.","phase":"commentary"}
        ],"tool_calls":[{"id":"a"},{"id":"b"}]}), 1),
        (json!({"role":"assistant","content":[],"tool_calls":[{"id":"a"},{"id":"b"}]}), 1),
        (json!({"role":"assistant","content":null,"tool_calls":[{"id":"a"}]}), 1),
    ] {
        assert_eq!(assistant_rows(std::slice::from_ref(&row)), expected, "{row}");
    }
}

#[test]
fn turn_limit_sync_ignores_empty_non_text_and_metadata_rows() {
    for row in [
        json!({"role":"assistant"}),
        json!({"role":"assistant","content":null}),
        json!({"role":"assistant","content":" \t\n"}),
        json!({"role":"assistant","content":[]}),
        json!({"role":"assistant","content":[{"type":"text","text":""}]}),
        json!({"role":"assistant","content":[{"type":"text","text":" \t\n"}]}),
        json!({"role":"assistant","content":[{"type":"text"}]}),
        json!({"role":"assistant","content":[{"type":"text","text":7}]}),
        json!({"role":"assistant","content":[{"type":"image_url","text":"not assistant text"}]}),
        json!({"role":"assistant","content":[{"text":"untyped metadata"}]}),
        json!({"role":"assistant","content":[{"type":"reasoning","text":"private metadata"}]}),
        json!({"role":"assistant","content":["not a text part"]}),
        json!({"role":"assistant","content":{"type":"text","text":"not an array"}}),
        json!({"role":"assistant","content":[],"tool_calls":[],
            "reasoning_content":"reasoning only","_responses_reasoning_order":[
                {"kind":"reasoning","item":{"type":"reasoning","encrypted_content":"sealed"}},
                {"kind":"message","bytes":12,"phase":"final_answer"}
            ]}),
        json!({"role":"user","content":[{"type":"text","text":"user text"}],"tool_calls":[{"id":"a"}]}),
        json!({"role":"tool","content":[{"type":"text","text":"receipt"}]}),
    ] {
        assert_eq!(assistant_rows(std::slice::from_ref(&row)), 0, "{row}");
    }
}

#[test]
fn turn_limit_sync_refit_preserves_the_current_user_and_tool_sidecars() {
    let tail = vec![
        json!({"role":"user","content":"CURRENT plus recall"}),
        json!({"role":"assistant","content":[
            {"type":"text","text":"Checking.","phase":"commentary"}
        ],"reasoning_content":"current reasoning","_responses_reasoning_order":[
            {"kind":"reasoning","item":{"type":"reasoning","id":"r-current","encrypted_content":"sealed-current"}},
            {"kind":"message","bytes":9,"phase":"commentary"},
            {"kind":"call","id":"effect-a"},
            {"kind":"call","id":"effect-b"}
        ],"tool_calls":[
            {"id":"effect-a","type":"function","function":{"name":"write_file","arguments":"{\"path\":\"a\"}"}},
            {"id":"effect-b","type":"function","function":{"name":"read_file","arguments":"{\"path\":\"b\"}"}}
        ]}),
        json!({"role":"tool","tool_call_id":"effect-b","name":"read_file","content":"receipt B"}),
        json!({"role":"tool","tool_call_id":"effect-a","name":"write_file","content":"receipt A"}),
        json!({"role":"user","content":"CURRENT steering after the receipts"}),
    ];
    let mut messages = vec![
        json!({"role":"system","content":"pinned system and task context"}),
        json!({"role":"user","content":"old question"}),
        json!({"role":"assistant","content":[
            {"type":"text","text":"Checking old work.","phase":"commentary"},
            {"type":"text","text":"Old answer.","phase":"final_answer"}
        ]}),
    ];
    messages.extend_from_slice(&tail);
    let summary = json!({"role":"user","content":"saved summary"});
    for streaming in [false, true] {
        let mut earlier = vec![
            json!({"role":"system","content":"projection system"}),
            summary.clone(),
            json!({"role":"assistant","content":"synthetic acknowledgement"}),
        ];
        earlier.extend_from_slice(&tail);
        earlier[3]["content"] = json!("projection prompt without recall");
        if streaming {
            earlier.push(json!({"role":"assistant","content":""}));
        }
        let entries = 4 + usize::from(streaming);
        let fitted = refit(&mut earlier, &messages, entries, true, false).unwrap();
        let mut expected = vec![messages[0].clone(), summary.clone()];
        expected.extend_from_slice(&tail);
        assert_eq!(fitted, expected);
        assert_eq!(assistant_rows(&messages), 2);
        assert_eq!(assistant_rows(&fitted), 1);
        assert_eq!(fitted[3]["tool_calls"][0]["id"], "effect-a");
        assert_eq!(fitted[4]["tool_call_id"], "effect-b");
        assert_eq!(fitted[5]["tool_call_id"], "effect-a");
        assert_eq!(fitted[3]["_responses_reasoning_order"], tail[1]["_responses_reasoning_order"]);
    }
}

#[test]
fn turn_limit_sync_rejects_phased_no_progress_after_the_full_join() {
    let tail = vec![
        json!({"role":"user","content":"CURRENT"}),
        json!({"role":"assistant","content":[
            {"type":"text","text":"Checking.","phase":"commentary"},
            {"type":"text","text":"Not finished.","phase":"final_answer"}
        ]}),
    ];
    let mut messages = vec![
        json!({"role":"system","content":"pinned"}),
        json!({"role":"user","content":"old question without an answer"}),
    ];
    messages.extend_from_slice(&tail);
    let mut earlier = vec![
        json!({"role":"system"}),
        json!({"role":"user","content":"summary"}),
        json!({"role":"assistant","content":"synthetic acknowledgement"}),
    ];
    earlier.extend_from_slice(&tail);
    let error = refit(&mut earlier, &messages, 1, true, false).unwrap_err();
    assert_eq!(error.to_string(), "No assistant turn removed by recovery");
}

#[test]
fn turn_limit_sync_rejects_a_misaligned_phased_current_tail() {
    let messages = vec![
        json!({"role":"system","content":"pinned"}),
        json!({"role":"user","content":"old question"}),
        json!({"role":"assistant","content":[
            {"type":"text","text":"prior answer","phase":"final_answer"}
        ]}),
    ];
    let mut earlier = vec![
        json!({"role":"system"}),
        json!({"role":"user","content":"summary"}),
        json!({"role":"assistant","content":"synthetic acknowledgement"}),
        json!({"role":"user","content":"projection prompt"}),
        json!({"role":"assistant","content":""}),
    ];
    let error = refit(&mut earlier, &messages, 1, true, false).unwrap_err();
    assert_eq!(error.to_string(), "Missing current prompt");
}
