use super::{Watch, idle_due};
use crate::settings::CompressionSettings;
use std::time::{Duration, Instant};

fn cycle(watch: &mut Watch, readings: &[usize]) {
    watch.note_compaction();
    for &tokens in readings {
        watch.note_request(tokens, 10_000);
    }
}

fn two_refills() -> Watch {
    let mut watch = Watch::default();
    for _ in 0..2 {
        cycle(&mut watch, &[9_600, 9_700, 10_050]);
        assert!(!watch.paused());
        assert!(!watch.take_warning());
    }
    watch
}

#[test]
fn only_completed_compactions_can_accrue_strikes() {
    let mut watch = Watch::default();
    for _ in 0..500 {
        watch.note_request(50, 10_000);
    }
    for _ in 0..500 {
        watch.note_request(10_050, 10_000);
    }
    assert!(!watch.paused());
    assert!(!watch.take_warning());

    cycle(&mut watch, &[9_600, 10_000, 10_000, 10_100]);
    cycle(&mut watch, &[9_600, 10_000]);
    assert!(!watch.paused());
    cycle(&mut watch, &[9_600, 10_000]);
    assert!(watch.paused());
}

#[test]
fn rapid_refills_warn_once_until_a_compaction_buys_real_headroom() {
    let mut watch = two_refills();
    // Just under 10% headroom, then a crossing on the third subsequent request.
    cycle(&mut watch, &[9_001, 9_300, 9_800, 10_000]);
    assert!(watch.paused());
    assert!(watch.take_warning());
    watch.note_request(8_000, 10_000);
    watch.note_request(10_500, 10_000);
    assert!(watch.paused());
    assert!(!watch.take_warning());

    // A forced compaction can still report its outcome through a pause.
    cycle(&mut watch, &[9_600, 10_010]);
    assert!(watch.paused());
    assert!(!watch.take_warning());
    cycle(&mut watch, &[9_000, 10_010]);
    assert!(!watch.paused());
    for _ in 0..3 {
        cycle(&mut watch, &[9_600, 10_010]);
    }
    assert!(watch.take_warning());
    assert!(!watch.take_warning());
}

#[test]
fn one_large_step_is_neutral_even_before_the_crossing() {
    let mut watch = two_refills();
    cycle(&mut watch, &[9_600, 12_100]);
    assert!(!watch.paused());
    cycle(&mut watch, &[9_600, 7_000, 9_500, 10_050]);
    assert!(!watch.paused());
    cycle(&mut watch, &[9_600, 12_099]);
    assert!(watch.paused());
}

#[test]
fn slow_refill_headroom_or_failure_breaks_an_untripped_streak() {
    for readings in [
        &[9_600, 9_700, 9_800, 9_900, 10_000][..],
        &[9_000, 10_000],
        &[10_000],
    ] {
        let mut watch = two_refills();
        cycle(&mut watch, readings);
        cycle(&mut watch, &[9_300, 10_050]);
        assert!(!watch.paused(), "{readings:?}");
    }
}

#[test]
fn two_failed_clearances_pause_even_if_the_second_prompt_shrank() {
    let mut watch = Watch::default();
    cycle(&mut watch, &[14_300, 15_000, 15_100]);
    assert!(!watch.paused());
    cycle(&mut watch, &[10_000]);
    assert!(watch.paused());
    assert!(watch.take_warning());
    assert!(!watch.take_warning());
    watch.note_request(9_999, 10_000);
    assert!(!watch.paused());
    cycle(&mut watch, &[10_100]);
    assert!(!watch.paused());
    cycle(&mut watch, &[10_100]);
    assert!(watch.take_warning());
}

#[test]
fn missing_usage_consumes_the_boundary_without_judging_it() {
    let mut watch = Watch::default();
    cycle(&mut watch, &[10_000]);
    cycle(&mut watch, &[0, 10_000]);
    assert!(!watch.paused());
    watch.note_compaction();
    watch.note_request(10_000, 0);
    watch.note_request(10_000, 10_000);
    assert!(!watch.paused());
    cycle(&mut watch, &[10_000]);
    assert!(watch.paused());
}

#[test]
fn ineffective_probe_gets_a_fresh_five_minute_window_on_failure() {
    let start = Instant::now();
    let mut watch = Watch::default();
    for _ in 0..2 {
        watch.note_compaction();
        watch.request_at(10_000, 10_000, start);
    }
    let probe = start + Duration::from_secs(300);
    assert!(watch.paused_at(probe - Duration::from_nanos(1)));
    assert!(!watch.paused_at(probe));
    watch.note_compaction();
    watch.request_at(10_000, 10_000, probe);
    assert!(watch.paused_at(probe + Duration::from_secs(299)));
    let retry = probe + Duration::from_secs(300);
    assert!(!watch.paused_at(retry));
    watch.note_compaction();
    watch.request_at(5_000, 10_000, retry);
    watch.note_compaction();
    watch.request_at(11_000, 10_000, retry);
    assert!(!watch.paused_at(retry));
}

#[test]
fn reset_for_a_new_model_discards_the_streak_pause_warning_and_pending_verdict() {
    let mut watch = two_refills();
    let mut previous = watch.clone();
    watch.reset();
    cycle(&mut watch, &[9_500, 10_000]);
    cycle(&mut previous, &[9_500, 10_000]);
    assert!(!watch.paused());
    assert!(previous.paused());
    previous.note_compaction();
    previous.reset();
    assert!(!previous.paused());
    assert!(!previous.take_warning());
    previous.note_request(10_500, 10_000);
    cycle(&mut previous, &[10_500]);
    assert!(!previous.paused());
}

#[test]
fn fractional_boundaries_do_not_round_down_or_overflow() {
    let mut watch = Watch::default();
    for _ in 0..3 {
        watch.note_compaction();
        watch.note_request(91, 101);
        watch.note_request(116, 101);
    }
    assert!(watch.paused());
    watch.reset();
    for _ in 0..3 {
        watch.note_compaction();
        watch.note_request(usize::MAX - 1, usize::MAX);
        watch.note_request(usize::MAX, usize::MAX);
    }
    assert!(watch.paused());
}

#[test]
fn idle_timing_is_opt_in_inclusive_and_independent_of_summary_modes() {
    let mut settings = CompressionSettings::default();
    assert!(!idle_due(&settings, Duration::MAX));
    settings.idle_compact_after_seconds = 60;
    assert!(!idle_due(&settings, Duration::from_millis(59_999)));
    assert!(idle_due(&settings, Duration::from_secs(60)));
    settings.prepare_ahead = false;
    settings.lean_tail = false;
    settings.rolling_summary = true;
    assert!(idle_due(&settings, Duration::from_secs(61)));
    settings.idle_compact_after_seconds = u64::MAX;
    assert!(!idle_due(&settings, Duration::from_secs(u64::MAX - 1)));
    assert!(idle_due(&settings, Duration::MAX));
}

#[test]
fn disabling_compression_blocks_idle_even_with_preparation_enabled() {
    let mut settings = CompressionSettings {
        enabled: false,
        idle_compact_after_seconds: 60,
        ..CompressionSettings::default()
    };
    assert!(settings.prepare_ahead);
    assert!(!idle_due(&settings, Duration::MAX));
    settings.enabled = true;
    settings.prepare_ahead = false;
    assert!(idle_due(&settings, Duration::from_secs(60)));
}
