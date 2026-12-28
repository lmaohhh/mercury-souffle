use super::{messages, prune};
use crate::context::{OMITTED, estimate};
use serde_json::{Value, json};

#[test]
fn small_handoff_fits_the_prepared_window_with_output_reserved() {
    let piece = format!(
        "User: {}\nAgent requested read_file: {{}}\nread_file returned: Port 8443\n\
         Agent: The port is 8443.\n\n",
        "a".repeat(4_200)
    );
    let request = messages("", &piece, true, None);
    assert_eq!(request.len(), 2);
    assert_eq!(request[0]["role"], "system");
    let system = request[0]["content"].as_str().unwrap();
    assert!(system.starts_with("You compress"));
    assert!(system.contains("## Historical Task Snapshot"));
    assert!(!system.contains("FOCUS TOPIC"));
    assert!(!system.contains("Port 8443"));
    assert_eq!(request[1]["role"], "user");
    assert_eq!(request[1]["content"], format!("Conversation:\n{piece}"));
    assert!(estimate(&request, &[]) + 1_024 <= 3_000);
}

#[test]
fn an_update_keeps_prior_evidence_separate_and_the_split_piece_exact() {
    let prior = "Port 8443; the command was only proposed.";
    let piece = "terminal (not run): User declined\nUser: 改成只读。\n";
    let request = messages(prior, piece, false, Some("  "));
    let system = request[0]["content"].as_str().unwrap();
    assert!(system.starts_with("You compress"));
    assert!(system.contains("continue numbering"));
    assert!(!system.contains(prior));
    assert!(!system.contains("FOCUS TOPIC"));
    assert_eq!(
        request[1]["content"],
        format!(
            "Summary so far:\n{prior}\n\n\
             Extend that summary with what follows, keeping everything still relevant.\n\n\
             Conversation:\n{piece}"
        )
    );
}

#[test]
fn focus_is_data_and_all_summary_inputs_are_scrubbed() {
    let request = messages(
        "api_key=prior_fixture",
        "User: use port 8443; password=piece_fixture",
        true,
        Some("database schema\nsecret=focus_fixture"),
    );
    let system = request[0]["content"].as_str().unwrap();
    assert!(system.contains("60-70%"));
    assert!(!system.contains("database schema"));
    let user = request[1]["content"].as_str().unwrap();
    assert!(user.contains("FOCUS TOPIC:"));
    assert!(user.contains("database schema"));
    assert!(user.contains("User: use port 8443"));
    assert!(user.contains("[REDACTED]"));
    assert!(!user.contains("_fixture"));
}

#[test]
fn large_updates_request_a_single_grounded_log_and_recoverable_originals() {
    let piece = "User: check changelog\nAgent: reading it\n".repeat(2_000);
    for prior in ["", "The changelog may be stale."] {
        let request = messages(prior, &piece, false, None);
        let system = request[0]["content"].as_str().unwrap();
        for heading in [
            "## Historical Task Snapshot",
            "## Constraints & Preferences",
            "## Completed Actions",
            "## Active State",
            "## Errors & Fixes",
            "## Unverified / Working Hypotheses",
            "## Detailed Session Log (oldest first)",
            "## User Messages (verbatim, newest first)",
            "## Context Recovery",
        ] {
            assert!(system.contains(heading), "missing {heading}");
        }
        assert!(system.contains("UNVERIFIED:"));
        assert!(system.contains("Mercury transcript"));
        assert!(!system.contains("session_search"));
        assert!(request[1]["content"].as_str().unwrap().ends_with(&piece));
    }
}

#[test]
fn writing_targets_scale_but_are_not_provider_limits() {
    let small = messages("", &"x".repeat(4_000), false, None);
    let large = messages("", &"x".repeat(200_000), false, None);
    assert!(small[0]["content"].as_str().unwrap().contains("Target ~200 tokens"));
    assert!(large[0]["content"].as_str().unwrap().contains("Target ~14000 tokens"));
    for row in small.iter().chain(&large) {
        assert_eq!(row.as_object().unwrap().len(), 2);
    }
}

fn ask(text: &str) -> Value {
    json!({"role":"user", "content":text})
}

fn answer() -> Value {
    json!({"role":"assistant", "content":"Reviewed the results."})
}

fn calls(ids: &[&str]) -> Value {
    let calls: Vec<_> = ids
        .iter()
        .map(|id| json!({"type":"function", "id":id,
            "function":{"name":"read_file", "arguments":"{\"path\":\"notes\"}"}}))
        .collect();
    json!({"role":"assistant", "content":"", "tool_calls":calls})
}

fn result(id: &str) -> Value {
    json!({"role":"tool", "tool_call_id":id,
        "content":format!("{id}: {} done", "界".repeat(2_700))})
}

#[test]
fn older_orphans_stop_at_budget_and_account_for_advertised_tools() {
    let original = vec![ask("go"), result("a"), result("b"), answer(), result("c")];
    let mut request = original.clone();
    let budget = estimate(&request, &[]);
    prune(&mut request, &[], budget);
    assert_eq!(request, original);
    let tools = [json!({"description":"read the notes"})];
    prune(&mut request, &tools, budget);
    let excerpt = request[1]["content"].as_str().unwrap();
    assert!(excerpt.starts_with("a: 界"));
    assert!(excerpt.ends_with(OMITTED));
    assert_eq!(&request[2..], &original[2..]);
    assert!(estimate(&request, &tools) <= budget);
}

#[test]
fn a_closed_parallel_group_shrinks_together_but_only_on_the_request() {
    let original = vec![
        ask("old"),
        calls(&["a", "b"]),
        result("b"),
        result("a"),
        answer(),
        ask("next"),
        calls(&["c"]),
        result("c"),
    ];
    let mut request = original.clone();
    let budget = estimate(&request, &[]) - 1;
    prune(&mut request, &[], budget);
    for i in [2, 3] {
        assert!(request[i]["content"].as_str().unwrap().ends_with(OMITTED));
        assert_eq!(request[i]["tool_call_id"], original[i]["tool_call_id"]);
        assert!(original[i]["content"].as_str().unwrap().ends_with(" done"));
    }
    assert_eq!(&request[..2], &original[..2]);
    assert_eq!(&request[4..], &original[4..]);
    assert!(estimate(&request, &[]) <= budget);
}

#[test]
fn a_live_parallel_round_and_earlier_calls_in_the_same_turn_stay_intact() {
    let mut request = vec![
        ask("old"),
        calls(&["old"]),
        result("old"),
        answer(),
        ask("ongoing"),
        calls(&["start"]),
        result("start"),
        calls(&["first", "second", "third"]),
        result("first"),
        result("second"),
        result("third"),
    ];
    let original = request.clone();
    prune(&mut request, &[], 0);
    assert_ne!(request[2], original[2]);
    assert_eq!(&request[3..], &original[3..]);
}

#[test]
fn notices_and_follow_ups_do_not_answer_pending_tools() {
    let mut request = vec![
        calls(&["a", "b", "c"]),
        result("a"),
        result("b"),
        result("c"),
        ask("new direction"),
        json!({"role":"system", "content":"notice"}),
        ask("queued"),
    ];
    let original = request.clone();
    prune(&mut request, &[], 1);
    assert_eq!(request, original);
}

#[test]
fn incomplete_or_ambiguous_groups_are_not_demoted_as_older_orphans() {
    for replies in [
        vec![result("a")],
        vec![result("a"), result("a")],
        vec![result("a"), result("other")],
    ] {
        let mut request = vec![ask("earlier"), calls(&["a", "b"])];
        request.extend(replies);
        request.extend([answer(), ask("now")]);
        let original = request.clone();
        prune(&mut request, &[], 0);
        assert_eq!(request, original);
    }
}

#[test]
fn summary_reentry_masks_derived_secrets_even_without_chat_filtering() {
    let request = messages(
        "password=old_fixture",
        "User: https://example.invalid/path?code=link_fixture&state=public",
        false,
        Some("review access_token=topic_fixture"),
    );
    let source = request[1]["content"].as_str().unwrap();
    assert!(!source.contains("_fixture"));
    assert!(source.contains("state=public"));
}

#[test]
fn repeated_pruning_does_not_shorten_media_or_rewrite_call_arguments() {
    let mut media = result("media");
    media["tool_media"] = json!({"parts":[{"type":"text", "text":"keep"}]});
    let mut request = vec![
        calls(&["text"]),
        result("text"),
        calls(&["media"]),
        media,
        answer(),
        ask("current"),
    ];
    let original = request.clone();
    prune(&mut request, &[], 1);
    assert_eq!(request[0], original[0]);
    assert_ne!(request[1], original[1]);
    assert_eq!(&request[2..], &original[2..]);
    let once = request.clone();
    prune(&mut request, &[], 0);
    assert_eq!(request, once);
}

#[test]
fn only_answer_text_in_a_responses_array_settles_a_tool_group() {
    for (content, settled) in [
        (json!([{"type":"text", "text":"Done"}]), true),
        (
            json!([{"type":"text", "phase":"final_answer", "text":"Done"}]),
            true,
        ),
        (
            json!([{"type":"text", "phase":"commentary", "text":"Working"}]),
            false,
        ),
        (json!([{"type":"text", "text":"  "}]), false),
        (json!([{"type":"reasoning", "text":"Working"}]), false),
    ] {
        let mut reply = answer();
        reply["content"] = content;
        let mut rows = vec![ask("old"), calls(&["id"]), result("id"), reply, ask("next")];
        let original = rows.clone();
        prune(&mut rows, &[], 0);
        assert_eq!(rows[2] != original[2], settled);
        assert_eq!(&rows[3..], &original[3..]);
    }
}

#[test]
fn a_blank_assistant_placeholder_does_not_settle_a_group_before_a_steer() {
    let mut request = vec![
        ask("previous"),
        calls(&["id"]),
        result("id"),
        answer(),
        ask("live"),
        calls(&["id"]),
        result("id"),
        json!({"role":"assistant", "content":""}),
        ask("queued instruction"),
    ];
    let original = request.clone();
    prune(&mut request, &[], 0);
    assert_ne!(request[2], original[2]);
    assert_eq!(&request[3..], &original[3..]);
}

#[test]
fn loaded_instructions_and_clarifications_protect_the_entire_batch() {
    for name in ["skill_view", "clarify"] {
        let mut caller = calls(&["file", "context"]);
        caller["tool_calls"][1]["function"]["name"] = json!(name);
        let mut request = vec![caller, result("file"), result("context"), answer(), ask("next")];
        let original = request.clone();
        prune(&mut request, &[], 0);
        assert_eq!(request, original);
    }
}
