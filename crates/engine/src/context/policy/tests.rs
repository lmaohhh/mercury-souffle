use super::*;
use crate::history::{Entry, Status, Turn};

#[test]
fn independent_token_bands_and_unknown_windows() {
    assert_eq!(threshold(750_000), 350_000);
    assert!(!preparable(307_999, 750_000));
    assert!(preparable(308_000, 750_000));
    assert!(!preparable(u64::MAX, usize::MAX));
    assert!(!preparable(1, 0));
    assert!(!preparable(0, 1));
    assert!(!preparable(19_199, 24_000));
    assert!(preparable(19_200, 24_000));
    assert_eq!(tail(750_000, true), 25_000);
    assert_eq!(tail(750_000, false), 225_000);
    assert_eq!(tail(96_000, true), 10_000);
    assert!(tail(2000, true) < threshold(2000));
}

fn exchange(text: &str) -> Turn {
    Turn { guards: Default::default(),
        prompt: text.into(),
        context: String::new(),
        model: "m".into(),
        status: Status::Complete,
        attachments: vec![],
        message_times: vec![],
        entries: vec![Entry::Assistant {
            text: "noted".into(),
            calls: vec![],
            continuation: None,
        }],
    }
}

#[test]
fn low_token_transcript_is_not_pressure_but_a_rejection_still_has_a_boundary() {
    let mut h = History::default();
    h.turns = (0..106).map(|_| exchange("hi")).collect();
    let size = super::super::conversation_size(&h, &[]);
    assert!(size < threshold(750_000));
    assert!(!preparable(size as u64, 750_000));
    assert_eq!(super::super::fold_through(&h, 105, tail(750_000, true)), 0);
    let cut = recovery_boundary(&h, 105, 750_000);
    assert!(cut > 0 && cut < 105);
    let after: usize = h.turns[cut..].iter().map(super::super::turn_tokens).sum();
    assert!(after < size);
}

#[test]
fn a_small_history_is_eligible_only_after_rejection_and_no_prefix_stays_a_noop() {
    let mut h = History::default();
    h.turns = vec![exchange("first request"), exchange("active")];
    assert_eq!(recovery_boundary(&h, 1, 750_000), 1);
    assert_eq!(recovery_boundary(&h, 0, 750_000), 0);
    assert!(!preparable(10, 750_000));
}
