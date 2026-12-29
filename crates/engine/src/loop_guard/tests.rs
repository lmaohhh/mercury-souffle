use super::{fingerprint as fp, output::*};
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
    assert!(guard.push(OutputChannel::Visible, "🧭").is_err());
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
    assert!(guard.finish(true).is_err());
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
