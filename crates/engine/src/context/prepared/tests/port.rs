//! Regression cases for confirmed server rejection. The caller has ALREADY
//! seen a rejection. A local turn count is not a trigger.
use super::*;

#[tokio::test]
async fn a_price_is_not_a_cap_and_null_is_not_consent() {
    let f = Fixture::new("Saved summary", true).await;
    let mut row = serde_json::to_value(&f.settings().prompt_cache_prices[0]).unwrap();
    row.as_object_mut()
        .unwrap()
        .remove("prepare_summary_budget_micros");
    ProfileSettings::update_dotted(f.root.path(), "prompt_cache_prices", json!([row.clone()]))
        .unwrap();
    let p = automatic(&f, 2800, 3000, 2).unwrap();
    assert_eq!(
        p.price.as_ref().unwrap().prepare_summary_budget_micros,
        None
    );
    assert!(
        serde_json::to_value(f.settings()).unwrap()["prompt_cache_prices"][0]
            .get("prepare_summary_budget_micros")
            .is_none()
    );
    for bad in [Value::Null, json!(-1), json!(10_000_001)] {
        row["prepare_summary_budget_micros"] = bad;
        assert!(
            ProfileSettings::update_dotted(
                f.root.path(),
                "prompt_cache_prices",
                json!([row.clone()])
            )
            .is_err()
        );
    }
    assert_eq!(f.count(), 0);
}

#[tokio::test]
async fn no_receipt_is_inferred_for_an_interrupted_batch() {
    let f = Fixture::new("Must never be dispatched.", true).await;
    let mut h = f.history();
    h.turns[0].entries.truncate(1);
    h.turns[0].status = Status::Interrupted;
    h.turns.push(active());
    let before = h.clone();
    let mut allowance = SummaryDispatchBudget::default();
    assert!(
        !compress_for_turn_limit(
            &mut h,
            3,
            &f.provider,
            6000,
            false,
            &f.session,
            &mut allowance
        )
        .await
        .unwrap()
    );
    assert_eq!(h, before);
    assert_eq!(f.count(), 0);
}
#[tokio::test]
async fn ready_preparation_without_a_price_records_tokens_not_a_free_quote() {
    let f = Fixture::new("A handoff", true).await;
    unprice(&f);
    let plan = automatic(&f, 2800, 3000, 2).unwrap();
    let job = SummaryPreparation {
        plan,
        session: f.session.clone(),
        identity: f.identity(),
        previous: None,
    };
    assert!(job.run(CancellationToken::new(), |_| true).await.unwrap());
    let rows = usage::read(&f.session).unwrap();
    assert_eq!(rows.len(), 1);
    assert!(rows[0].unpriced_preparation);
    assert_eq!(rows[0].prepared_summary_micros, None);
    let ledger = usage::summary(&f.session).unwrap();
    assert_eq!(
        (
            ledger.unpriced_preparations,
            ledger.prepared_summaries,
            ledger.metered_requests
        ),
        (1, 1, 1)
    );
}
#[tokio::test]
async fn disabling_automatic_compression_stops_both_recovery_and_preparation() {
    let f = Fixture::new("No dispatch", true).await;
    unprice(&f);
    ProfileSettings::update_dotted(f.root.path(), "compression.enabled", json!(false)).unwrap();
    assert!(automatic(&f, 2800, 3000, 2).is_none());
    let mut h = f.history();
    h.turns.push(active());
    let before = h.clone();
    assert!(
        !compress_for_turn_limit(
            &mut h,
            3,
            &f.provider,
            6000,
            false,
            &f.session,
            &mut SummaryDispatchBudget::default()
        )
        .await
        .unwrap()
    );
    assert_eq!(h, before);
    assert_eq!(f.count(), 0);
}
#[tokio::test]
async fn no_completed_assistant_entry_means_no_recovery() {
    let f = Fixture::new("No dispatch", true).await;
    let mut h = f.history();
    h.turns.truncate(1);
    h.turns[0].entries.clear();
    h.turns.push(active());
    let before = h.clone();
    assert!(
        !compress_for_turn_limit(
            &mut h,
            1,
            &f.provider,
            6000,
            false,
            &f.session,
            &mut SummaryDispatchBudget::default()
        )
        .await
        .unwrap()
    );
    assert_eq!(h, before);
    assert_eq!(f.count(), 0);
}

#[tokio::test]
async fn only_the_final_authorization_can_accept_an_operator_waiter() {
    let f = Fixture::new("Handoff", true).await;
    unprice(&f);
    let plan = automatic(&f, 2800, 3000, 2).unwrap();
    let job = SummaryPreparation {
        plan,
        session: f.session.clone(),
        identity: f.identity(),
        previous: None,
    };
    let reserved = job.reserve().unwrap();
    let phases = std::cell::RefCell::new(Vec::new());
    let result = reserved
        .run_guarded(CancellationToken::new(), |_, publishing| {
            phases.borrow_mut().push((publishing, f.count()));
            true
        })
        .await
        .unwrap();
    assert!(result);
    assert_eq!(phases.into_inner(), vec![(false, 0), (false, 0), (true, 1)]);
    assert!(f.history().active_summary().is_none());
}

#[tokio::test]
async fn one_idle_pass_advances_exactly_one_exchange_and_never_writes_history_itself() {
    let f = Fixture::new("Idle handoff", true).await;
    unprice(&f);
    ProfileSettings::update_dotted(
        f.root.path(),
        "compression.idle_compact_after_seconds",
        json!(90),
    )
    .unwrap();
    let plan = automatic(&f, 1300, 3000, 2).unwrap();
    let job = SummaryPreparation {
        plan,
        session: f.session.clone(),
        identity: f.identity(),
        previous: None,
    };
    assert_eq!(job.delay(), Duration::from_secs(90));
    let project = job.rolling_projection().unwrap();
    let before = f.history();
    assert!(job.run(CancellationToken::new(), |_| true).await.unwrap());
    assert_eq!(f.history(), before);
    let next = project(&before).unwrap();
    assert_eq!(next.turns, before.turns);
    assert_eq!(next.active_summary().unwrap().through, 1);
    assert_eq!(f.count(), 1);
}

#[tokio::test]
async fn a_cancelled_reservation_unblocks_future_work_without_charging_a_request() {
    let f = Fixture::new("New summary", true).await;
    let first = f.job().reserve().unwrap();
    assert!(f.job().reserve().is_none());
    let cancel = CancellationToken::new();
    cancel.cancel();
    assert!(!first.run(cancel, |_| true).await.unwrap());
    assert_eq!(f.count(), 0);
    assert!(f.run().await);
    assert_eq!(f.count(), 1);
}

fn unprice(f: &Fixture) {
    ProfileSettings::update_dotted(f.root.path(), "prompt_cache_prices", json!([])).unwrap();
}

fn automatic(f: &Fixture, prompt: u64, budget: usize, index: usize) -> Option<Plan> {
    Plan::for_chat(
        &f.provider,
        &f.settings(),
        Usage {
            input: prompt,
            ..Usage::default()
        },
        budget,
        index,
    )
}

#[tokio::test]
async fn preparation_is_default_on_without_a_price_or_plugin_but_never_count_triggered() {
    let f = Fixture::new("Use the saved draft.", true).await;
    unprice(&f);
    assert!(f.settings().compression.prepare_ahead);
    for turn in [1, 80, 90, 100, 105, 106, 1000] {
        assert!(automatic(&f, 307_999, 750_000, turn).is_none());
    }
    assert!(automatic(&f, 308_000, 750_000, 1).is_some());
    assert!(automatic(&f, 0, 750_000, 106).is_none());
    assert!(automatic(&f, u64::MAX, usize::MAX, 106).is_none());
    let pending = automatic(&f, 350_000, 750_000, 2).unwrap();
    ProfileSettings::update_dotted(f.root.path(), "compression.prepare_ahead", json!(false))
        .unwrap();
    assert!(automatic(&f, 350_000, 750_000, 2).is_none());
    let job = SummaryPreparation {
        plan: pending,
        session: f.session.clone(),
        identity: f.identity(),
        previous: None,
    };
    assert!(!job.run(CancellationToken::new(), |_| true).await.unwrap());
    assert_eq!(f.count(), 0);
}

#[tokio::test]
async fn a_budget_of_zero_is_not_an_absent_price_and_a_small_limit_never_dispatches() {
    let f = Fixture::new("Over budget", true).await;
    f.configure(0);
    assert!(automatic(&f, 2800, 3000, 2).is_none());
    f.configure(1);
    let plan = automatic(&f, 2800, 3000, 2).unwrap();
    let job = SummaryPreparation {
        plan,
        session: f.session.clone(),
        identity: f.identity(),
        previous: None,
    };
    assert!(!job.run(CancellationToken::new(), |_| true).await.unwrap());
    assert_eq!(f.count(), 0);
    unprice(&f);
    let plan = automatic(&f, 2800, 3000, 2).unwrap();
    assert!(plan.price.is_none());
}

#[tokio::test]
async fn selected_route_has_no_small_cap_and_rechecks_opt_out_before_use() {
    let f = Fixture::new("A prepared answer", true).await;
    unprice(&f);
    let plan = automatic(&f, 2800, 3000, 2).unwrap();
    let job = SummaryPreparation {
        plan,
        session: f.session.clone(),
        identity: f.identity(),
        previous: None,
    };
    assert!(job.run(CancellationToken::new(), |_| true).await.unwrap());
    let request = f.log.lock().unwrap()[0].clone();
    assert!(request.get("tools").is_none());
    assert!(request.get("max_tokens").is_none());
    assert!(request.get("max_completion_tokens").is_none());
    let mut h = f.history();
    assert!(h.active_summary().is_none());
    let old = h.turns.clone();
    assert!(
        compress(
            &mut h,
            2,
            &f.provider,
            6000,
            f.settings().redact_secrets,
            &f.session,
            None
        )
        .await
        .unwrap()
    );
    assert_eq!(h.active_summary().unwrap().text, "A prepared answer");
    assert_eq!(h.turns, old);
    ProfileSettings::update_dotted(f.root.path(), "compression.prepare_ahead", json!(false))
        .unwrap();
    assert!(!reuse(
        &mut f.history(),
        2,
        &f.provider,
        6000,
        f.settings().redact_secrets,
        &f.session
    ));
    assert_eq!(f.count(), 1);
}

fn long_history(f: &Fixture) -> (Store, History) {
    let (store, mut h) = Store::open(&f.session).unwrap();
    h.turns = (0..105)
        .map(|i| turn(&format!("Requirement {i}: {}", "x".repeat(480))))
        .collect();
    store.save(&h).unwrap();
    (store, h)
}

fn active() -> Turn {
    let mut t = turn("Keep this request.");
    t.status = Status::Running;
    t.entries = vec![
        Entry::Assistant {
            text: String::new(),
            continuation: None,
            calls: vec![ToolCall {
                id: "effect".into(),
                name: "write_file".into(),
                arguments: "{}".into(),
            }],
        },
        Entry::Tool {
            id: "effect".into(),
            name: "write_file".into(),
            approved: true,
            result: "completed result".into(),
            content: None,
        },
    ];
    t
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Ready,
    Running,
    Absent,
    Stale,
    Failed,
}

async fn exercise_rejection(state: State) {
    let f = Fixture::new(
        if state == State::Failed {
            ""
        } else {
            "Prepared or initial inline"
        },
        true,
    )
    .await;
    unprice(&f);
    let (store, mut history) = long_history(&f);
    let redact = f.settings().redact_secrets;
    let plan = automatic(&f, 35000, 60000, 104).unwrap();
    let job = SummaryPreparation {
        plan,
        session: f.session.clone(),
        identity: f.identity(),
        previous: None,
    };
    let task = match state {
        State::Absent => None,
        State::Running | State::Failed => Some(job.reserve().expect("single worker")),
        _ => {
            assert!(job.run(CancellationToken::new(), |_| true).await.unwrap());
            None
        }
    };
    if state == State::Stale {
        history.turns[5].prompt.push_str(" changed branch");
    }
    history.turns.push(active());
    let before = history.turns.clone();
    let mut allowance = SummaryDispatchBudget::default();
    let recover = compress_for_turn_limit(
        &mut history,
        105,
        &f.provider,
        60000,
        redact,
        &f.session,
        &mut allowance,
    );
    let worker = async {
        if let Some(work) = task {
            // A biased join first polls the recovery future. A missed join
            // would send an inline request instead of subscribing to this job.
            assert!(work.has_waiter());
            let ok = work.run(CancellationToken::new(), |_| true).await.unwrap();
            assert_eq!(ok, state == State::Running);
        }
    };
    let (result, ()) = tokio::join!(biased; recover, worker);
    assert!(result.unwrap(), "{state:?}");
    let missed = matches!(state, State::Absent | State::Stale | State::Failed);
    assert_eq!(allowance.used, usize::from(missed));
    assert_eq!(
        f.count(),
        if matches!(state, State::Stale | State::Failed) {
            2
        } else {
            1
        }
    );
    store.save(&history).unwrap();
    for h in [history, f.history()] {
        assert_eq!(h.turns, before);
        let sent = crate::provider::messages(&h, &f.session).unwrap();
        assert!(sent.iter().filter(|row| row["role"] == "assistant").count() < 100);
        assert_eq!(sent.last().unwrap()["tool_call_id"], "effect");
        assert_eq!(sent.last().unwrap()["content"], "completed result");
        assert!(
            h.active_summary()
                .unwrap()
                .text
                .contains(if f.count() == 2 {
                    "Inline fallback"
                } else {
                    "Prepared"
                })
        );
    }
}

#[tokio::test]
async fn server_recovery_ready() {
    exercise_rejection(State::Ready).await;
}
#[tokio::test]
async fn server_recovery_running() {
    exercise_rejection(State::Running).await;
}
#[tokio::test]
async fn server_recovery_absent() {
    exercise_rejection(State::Absent).await;
}
#[tokio::test]
async fn server_recovery_stale() {
    exercise_rejection(State::Stale).await;
}
#[tokio::test]
async fn server_recovery_failed() {
    exercise_rejection(State::Failed).await;
}

// Reuses the existing Fixture, automatic, long_history, unprice and active.
// It tests the real signed preparation path, not a hand-built candidate.

#[tokio::test]
async fn server_recovery_ready_preserves_an_exhausted_foreground_allowance() {
    let f = Fixture::new("Prepared prefix with a completed task snapshot.", true).await;
    unprice(&f);
    let (_store, mut history) = long_history(&f);
    let job = SummaryPreparation {
        plan: automatic(&f, 35_000, 60_000, 104).unwrap(),
        session: f.session.clone(),
        identity: f.identity(),
        previous: None,
    };
    assert!(job.run(CancellationToken::new(), |_| true).await.unwrap());
    assert_eq!(f.count(), 1, "one separately accounted preparation request");
    assert!(f.history().active_summary().is_none(), "preparation is not a history commit");
    history.turns.push(active());
    let original = history.turns.clone();
    let mut allowance = SummaryDispatchBudget::default();
    assert!(allowance.take());
    assert!(allowance.take());
    assert!(!allowance.take());
    assert!(compress_for_turn_limit(
        &mut history, 105, &f.provider, 60_000, f.settings().redact_secrets,
        &f.session, &mut allowance,
    ).await.unwrap());
    assert_eq!(history.turns, original);
    assert_eq!(history.active_summary().unwrap().text,
        "Prepared prefix with a completed task snapshot.");
    assert_eq!(allowance.used, 2, "reuse neither spends nor resets the turn's foreground budget");
    assert!(!allowance.take());
    assert_eq!(f.count(), 1, "ready reuse must not make a fresh summary send");
    let rendered = crate::provider::messages(&history, &f.session).unwrap();
    assert_eq!(rendered.last().unwrap()["tool_call_id"], "effect");
    assert_eq!(rendered.last().unwrap()["content"], "completed result");
}
