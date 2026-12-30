use super::{fingerprint as fp, output::*, tools::*};
use serde_json::json;

fn prose(n: usize) -> String {
    (0..n).map(|i| format!("Section {i:05}: atlas route {i:05} visits distinct node {i:05}.\n")).collect()
}

#[test]
fn output_thresholds_count_unicode_scalars() {
    assert!(!dominated(&"🧭".repeat(399)).repeated);
    assert!(dominated(&"🧭".repeat(400)).repeated);
    let mut guard = AttemptOutputGuard::default();
    guard.push(OutputChannel::Visible, &"🧭".repeat(15_999)).unwrap();
    guard.finish(false).unwrap();
    let mut guard = AttemptOutputGuard::default();
    assert!(guard.push(OutputChannel::Visible, &"🧭".repeat(16_000)).is_err());
}

#[test]
fn output_shape_distinguishes_loops_from_distinct_rows() {
    for text in ["I will re-check the same unchanged fixture result.\n".repeat(400),
        "请核对工具结果后换一种方法。".repeat(1600),
        "行🧭e\u{301}再试一次。".repeat(2000), prose(5).repeat(80)] {
        let mut guard = AttemptOutputGuard::default();
        assert!(guard.push(OutputChannel::Visible, &text).and_then(|_| guard.finish(false)).is_err());
    }
    for text in [prose(1600), "echo\n".repeat(5)] {
        let mut guard = AttemptOutputGuard::default();
        guard.push(OutputChannel::Visible, &text).unwrap();
        guard.finish(false).unwrap();
    }
    let changing: String = (0..400).map(|i| format!("{} {i}\n", "same content ".repeat(12))).collect();
    assert!(dominated(&changing).repeated);
    assert!(!runaway(&changing).repeated);
}

#[test]
fn output_watch_is_chunk_independent_and_bounded() {
    let text = prose(1600) + &"I will re-check the same unchanged fixture result.\n".repeat(3000);
    for width in [1, 7, 16_383, 16_384, 65_535, 65_536, usize::MAX] {
        let mut guard = AttemptOutputGuard::default();
        let chars: Vec<char> = text.chars().collect();
        let stopped = chars.chunks(width).any(|chunk| guard.push(OutputChannel::Visible, &chunk.iter().collect::<String>()).is_err());
        assert!(stopped);
        assert!(guard.retained_scalars() <= 3 * TAIL);
    }
    let mut guard = AttemptOutputGuard::default();
    guard.push(OutputChannel::Visible, &"a".repeat(9000)).unwrap();
    guard.push(OutputChannel::Reasoning, &"b".repeat(9000)).unwrap();
    guard.finish(false).unwrap();
    assert!(guard.finish(true).is_ok(), "a completed attempt cannot be interrupted a second time");
    guard.begin().unwrap();
    guard.push(OutputChannel::Visible, &"a".repeat(9000)).unwrap();
    guard.push(OutputChannel::Reasoning, &"b".repeat(9000)).unwrap();
    assert!(guard.finish(true).is_err());
}



#[test]
fn completed_output_attempt_cannot_be_reclassified_when_later_tools_are_cancelled() {
    let mut guard = AttemptOutputGuard::default();
    guard.begin().unwrap();
    guard.push(OutputChannel::Visible, &"completed fixture sentence. ".repeat(40)).unwrap();
    guard.finish(false).unwrap();
    assert!(guard.finish(true).is_ok(), "a later cancellation owns no completed physical attempt");
    guard.begin().unwrap();
    guard.push(OutputChannel::Visible, &"interrupted fixture sentence. ".repeat(40)).unwrap();
    assert!(guard.finish(true).is_err(), "a genuinely interrupted sub-floor loop still stops");
}

#[test]
fn argument_and_result_identity_is_canonical_but_not_fuzzy() {
    let a = json!({"b":{"y":2,"x":"🧭"},"a":1});
    let b = serde_json::from_str(r#"{ "a":1,"b":{"x":"\ud83e\udded","y":2}}"#).unwrap();
    assert_eq!(fp::arguments("owner", "read_file", &a), fp::arguments("owner", "read_file", &b));
    assert_ne!(fp::arguments("owner", "read_file", &a), fp::arguments("other", "read_file", &a));
    for (a, b) in [(json!([1,2]),json!([2,1])),(json!(1),json!("1")),(json!("é"),json!("e\u{301}"))] {
        assert_ne!(fp::value(&a), fp::value(&b));
    }
    let a = json!({"duration_seconds":1,"kernel":{"execution_count":1,"data":3}});
    let b = json!({"duration_seconds":2,"kernel":{"execution_count":2,"data":3}});
    assert_eq!(fp::result("execute_code", &a), fp::result("execute_code", &b));
    assert_ne!(fp::result("other", &a), fp::result("other", &b));
    let changed = json!({"duration_seconds":2,"kernel":{"execution_count":2,"data":4}});
    assert_ne!(fp::result("execute_code", &a), fp::result("execute_code", &changed));
    assert_eq!(fp::effect(&json!({"ok":true,"comment_id":"one","created_at":1})),
        fp::effect(&json!({"created_at":2,"comment_id":"two","ok":true})));
    assert_ne!(fp::value(&json!({"id":1})), fp::value(&json!({"id":2})));
    assert!(fp::value(&json!("x".repeat(fp::MAX_BYTES + 1))).is_none());
}

fn admit(guard: &mut ToolLoopGuard, name: &str, args: serde_json::Value, policy: ToolPolicy) -> Admission {
    guard.admit_batch(&[("native", name, &args, policy)]).unwrap().pop().unwrap()
}
fn executed(guard: &mut ToolLoopGuard, name: &str, args: serde_json::Value, value: serde_json::Value, policy: ToolPolicy) -> Vec<super::GuardReceipt> {
    let Admission::Permit(permit) = admit(guard, name, args, policy) else { panic!("unexpected refusal") };
    guard.observe(permit, OutcomeKind::Executed, &value)
}
fn refusal(admission: Admission) -> super::GuardCode {
    let Admission::Refuse(receipt) = admission else { panic!("expected refusal") };
    receipt.code
}

#[test]
fn repeated_failures_warn_second_refuse_sixth() {
    let mut guard = ToolLoopGuard::new(100);
    for attempt in 1..=5 {
        let notices = executed(&mut guard,"read_file",json!({"path":"secret-fixture"}),json!({"error":format!("different {attempt}")}),ToolPolicy::Read);
        assert_eq!(notices.iter().any(|n| n.code == super::GuardCode::ExactFailure), attempt == 2);
        assert!(!serde_json::to_string(&notices).unwrap().contains("secret-fixture"));
    }
    assert_eq!(refusal(admit(&mut guard,"read_file",json!({"path":"secret-fixture"}),ToolPolicy::Read)), super::GuardCode::ExactFailure);
    assert!(matches!(admit(&mut guard,"read_file",json!({"path":"other"}),ToolPolicy::Read), Admission::Permit(_)));
    for i in 0..8 { executed(&mut guard,"other",json!({"i":i}),json!({"error":"failed"}),ToolPolicy::Effect); }
}

#[test]
fn unchanged_reads_warn_second_refuse_sixth_across_interleaving() {
    let mut guard = ToolLoopGuard::new(100);
    for attempt in 1..=5 {
        let notices = executed(&mut guard,"read_file",json!({"path":"a"}),json!({"content":"same"}),ToolPolicy::Read);
        assert_eq!(notices.iter().any(|n| n.code == super::GuardCode::UnchangedRead), attempt == 2);
        executed(&mut guard,"read_file",json!({"path":format!("b{attempt}")}),json!(attempt),ToolPolicy::Read);
    }
    assert_eq!(refusal(admit(&mut guard,"read_file",json!({"path":"a"}),ToolPolicy::Read)),super::GuardCode::UnchangedRead);
}

#[test]
fn real_change_resets_streak_once_but_refusals_do_not() {
    let mut guard = ToolLoopGuard::new(100);
    for _ in 0..5 { executed(&mut guard,"read_file",json!({}),json!({"error":"failed"}),ToolPolicy::Read); }
    assert!(matches!(admit(&mut guard,"read_file",json!({}),ToolPolicy::Read),Admission::Refuse(_)));
    executed(&mut guard,"patch",json!({"hunks":[1]}),json!({"ok":true}),ToolPolicy::Mutation);
    executed(&mut guard,"read_file",json!({}),json!({"error":"still failed"}),ToolPolicy::Read);
    assert!(matches!(admit(&mut guard,"read_file",json!({}),ToolPolicy::Read),Admission::Refuse(_)));
    let Admission::Permit(permit) = admit(&mut guard,"write_file",json!({}),ToolPolicy::Mutation) else { panic!() };
    assert!(guard.observe(permit,OutcomeKind::NotRun,&json!({"ok":true})).is_empty());
    assert!(matches!(admit(&mut guard,"read_file",json!({}),ToolPolicy::Read),Admission::Refuse(_)));
}

#[test]
fn cycles_two_to_four_advise_after_three_and_five_laps() {
    for period in 2..=4 {
        let mut guard = ToolLoopGuard::new(100);
        let mut laps = Vec::new();
        for lap in 1..=5 {
            for i in 0..period {
                let notices = executed(&mut guard,"observe",json!({"i":i}),json!({"i":i}),ToolPolicy::Diagnostic);
                if i + 1 == period && notices.iter().any(|n| n.code == super::GuardCode::ShortCycle) { laps.push(lap); }
            }
        }
        assert_eq!(laps,vec![3,5]);
    }
}

#[test]
fn repeatable_polling_and_changed_results_are_not_loops() {
    let mut guard = ToolLoopGuard::new(100);
    for _ in 0..20 { assert!(executed(&mut guard,"process_manage",json!({"action":"wait"}),json!({"status":"running"}),ToolPolicy::Poll).is_empty()); }
    for i in 0..20 { executed(&mut guard,"read_file",json!({}),json!({"id":i}),ToolPolicy::Read); }
    assert!(matches!(admit(&mut guard,"read_file",json!({}),ToolPolicy::Read),Admission::Permit(_)));
    for _ in 0..5 { executed(&mut guard,"poll",json!({}),json!({"isError":true}),ToolPolicy::Poll); }
    assert!(matches!(admit(&mut guard,"poll",json!({}),ToolPolicy::Poll),Admission::Refuse(_)));
}

#[test]
fn successful_side_effect_replays_ignore_receipt_ids_not_business_changes() {
    let mut guard = ToolLoopGuard::new(100);
    for i in 0..5 {
        let notices = executed(&mut guard,"post",json!({"body":"same"}),json!({"ok":true,"comment_id":i,"created_at":i,"url":format!("/{i}")}),ToolPolicy::Effect);
        assert_eq!(notices.iter().any(|n| n.code == super::GuardCode::RepeatedEffect),i==2);
    }
    assert_eq!(refusal(admit(&mut guard,"post",json!({"body":"same"}),ToolPolicy::Effect)),super::GuardCode::RepeatedEffect);
    executed(&mut guard,"post",json!({"body":"new"}),json!({"ok":true}),ToolPolicy::Effect);
    assert!(matches!(admit(&mut guard,"post",json!({"body":"same"}),ToolPolicy::Effect),Admission::Permit(_)));
}

#[test]
fn typed_failures_and_rate_limits_do_not_misclassify_success() {
    for value in [json!({"error":"failure"}),json!({"isError":true}),json!({"status":"failed"}),json!({"exit_code":1})] { assert!(failed(&value)); }
    for value in [json!({"content":"quoted error"}),json!({"data":{"error":"nested"}}),json!({"success":false}),json!({"stderr":"warning"}),json!({"status":"running"}),json!({"guardrail_refusal":true,"error":"real failure"})] {
        assert_eq!(failed(&value), value.get("error").is_some());
    }
}

#[test]
fn state_caps_bound_work_without_global_false_refusal() {
    let mut guard = ToolLoopGuard::new(5000);
    for _ in 0..5 { executed(&mut guard,"hot",json!({}),json!({"error":"no"}),ToolPolicy::Read); }
    for i in 0..4500 { executed(&mut guard,"novel",json!({"i":i}),json!({"i":i}),ToolPolicy::Read); }
    assert_eq!(refusal(admit(&mut guard,"hot",json!({}),ToolPolicy::Read)),super::GuardCode::ExactFailure);
    assert!(guard.retained() <= 5000);
    assert!(guard.history_len() <= 64);
    let fresh = ToolLoopGuard::new(8 * 2 * 51);
    assert_eq!(fresh.retained(),0);
}
