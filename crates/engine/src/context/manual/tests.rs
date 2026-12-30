use super::*;
use crate::history::{Entry, Status, Summary, ToolCall, Turn};

fn exchanges(count: usize) -> History {
    let mut history = History::default();
    for index in 0..count {
        history.turns.push(Turn { guards: Default::default(),
            attachments: vec![],
            prompt: format!("question {index}"),
            context: String::new(),
            model: "fixture".into(),
            entries: vec![Entry::Assistant {
                text: format!("answer {index}"),
                calls: vec![],
                continuation: None,
            }],
            status: Status::Complete,
            message_times: vec![],
        });
    }
    history
}

#[test]
fn only_plain_requests_can_seal_or_reuse_prepared_work() {
    assert!(ManualCompression::parse("  ").unwrap().is_plain());
    for raw in ["here", "--keep=2", "database schema", "--preview"] {
        assert!(!ManualCompression::parse(raw).unwrap().is_plain(), "{raw}");
    }
    for raw in ["--aggressive", "here 3 --AGGRESSIVE", "--aggressive --preview"] {
        assert!(ManualCompression::parse(raw).is_err(), "{raw}");
    }
}

#[test]
fn aliases_and_clamps_select_whole_exchanges() {
    let history = exchanges(105);
    for (raw, through) in [
        ("here", 103),
        ("HeRe invalid", 103),
        ("up TO here 4", 101),
        ("--keep 5", 100),
        ("-K 5", 100),
        ("--KEEP=5", 100),
        ("here 0", 104),
        ("here -1", 104),
        ("here 9999", 5),
    ] {
        let request = ManualCompression::parse(raw).unwrap();
        assert_eq!(request.through(&history), through, "{raw}");
        assert!(request.focus.is_none());
        assert!(request.preview(&history).is_none());
    }
}

#[test]
fn focus_keeps_case_and_preview_flags_never_become_instructions() {
    let history = exchanges(4);
    for flag in ["--preview", "--DRY-RUN", "--dryrun"] {
        let request = ManualCompression::parse(&format!("DB {flag}  Schema")).unwrap();
        assert_eq!(request.focus.as_deref(), Some("DB Schema"));
        let report = request.preview(&history).unwrap();
        assert_eq!(report["partial"], false);
        assert_eq!(report["head_count"], 8);
        assert_eq!(report["tail_count"], 0);
        assert!(report["lines"].to_string().contains("DB Schema"));
    }
    let report = ManualCompression::parse("--preview password=private-value")
        .unwrap().preview(&history).unwrap();
    assert!(!report.to_string().contains("private-value"));
}

#[test]
fn preview_counts_rows_not_tool_rounds_and_leaves_the_transcript_intact() {
    let mut history = exchanges(5);
    history.turns[3].entries.splice(0..0, [
        Entry::Assistant {
            text: String::new(),
            calls: vec![ToolCall { id: "c".into(), name: "read".into(), arguments: "{}".into() }],
            continuation: None,
        },
        Entry::Tool {
            id: "c".into(), name: "read".into(), approved: true,
            result: "kept result".into(), content: None,
        },
    ]);
    history.summary = Some(Summary { through: 1, text: "prior".into(), compressions: 1 });
    let before = history.clone();
    let request = ManualCompression::parse("here --preview").unwrap();
    assert_eq!(request.through(&history), 3);
    let report = request.preview(&history).unwrap();
    assert_eq!(report["partial"], true);
    assert_eq!(report["head_count"], 4);
    assert_eq!(report["tail_count"], 6);
    assert_eq!(report["message_count"], 10);
    assert!(report["lines"].to_string().contains("last 2 exchange"));
    assert_eq!(history, before);
}

#[test]
fn degenerate_here_falls_back_to_full_but_never_folds_an_unanswered_tail() {
    let mut history = exchanges(2);
    let request = ManualCompression::parse("--preview here 5").unwrap();
    let report = request.preview(&history).unwrap();
    assert_eq!(report["head_count"], 4);
    assert_eq!(report["partial"], false);
    assert!(report["lines"].to_string().contains("falling back"));
    history.turns[1].entries.clear();
    assert_eq!(request.through(&history), 1);
    assert_eq!(ManualCompression::parse("focus").unwrap().through(&history), 1);
    history.turns[0].entries.clear();
    assert_eq!(request.through(&history), 0);
    assert_eq!(request.through(&History::default()), 0);
}

#[tokio::test]
async fn engine_preview_cannot_start_fresh_or_prepared_work() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("not-a-profile");
    std::fs::write(&file, b"not a directory").unwrap();
    let mut history = exchanges(4);
    let before = history.clone();
    for args in ["--preview", "here 1 --dryrun", "topic --dry-run"] {
        let request = ManualCompression::parse(args).unwrap();
        let changed = compress_manual(
            &mut history, Config::default(), &file, &file,
            Default::default(), None, &request,
        ).await.unwrap();
        assert!(!changed);
        assert_eq!(history, before);
    }
}
