use super::*;
use support::{Frame,loops,reply,tool_reply};
use mercury_engine::{Entry,Status};

#[tokio::test]
async fn looped_partial_does_not_retry_continue_or_fallback() {
    for wire in Wire::ALL {
        for reasoning in [false,true] {
            let script=Script::new(vec![Frame::sse(reply(wire,&loops(),reasoning,false))]);
            let peer=Peer::start(script.clone()).await;
            let secondary=Script::new(vec![Frame::sse(reply(wire,"secondary healthy",false,false))]);
            let backup=Peer::start(secondary.clone()).await;
            let root=tempfile::tempdir().unwrap();profile(root.path());fallback(root.path(),&backup,wire);
            let mut session=Session::open(root.path()).unwrap();
            run(&mut session,config(&peer,wire)).await;
            let turn=&session.history().turns[0];
            assert!(matches!(&turn.status,Status::Failed(_)));
            assert!(turn.guards.guard_output.is_some());
            assert_eq!(script.sends(),1);
            assert_eq!(secondary.sends(),0,"available fallback must not receive degenerate output");
            assert!(!turn.accepted_view().entries.iter().any(|e|matches!(e,Entry::Assistant{calls,..} if !calls.is_empty())));
            let failed=turn.clone();
            let control=tempfile::tempdir().unwrap();profile(control.path());fallback(control.path(),&backup,wire);
            script.push(Frame::json(json!({"error":{"type":"authentication_error","message":"synthetic pre-output rejection"}})).status(401));
            let mut recoverable=Session::open(control.path()).unwrap();
            run(&mut recoverable,config(&peer,wire)).await;
            assert_eq!(recoverable.history().turns[0].status,Status::Complete);
            assert_eq!(recoverable.history().turns[0].model,"guard-secondary");
            assert!(recoverable.history().turns[0].guards.guard_output.is_none());
            assert_eq!(script.sends(),2,"one rejected-output send and one pre-output control; no continuation");
            assert_eq!(secondary.sends(),1,"the same secondary must be genuinely reachable");
            assert_route(&script,wire,"guard-fixture",2);
            assert_route(&secondary,wire,"guard-secondary",1);
            assert_eq!(session.history().turns[0],failed);
        }
    }
}
#[tokio::test]
async fn loop_stop_preserves_prior_turns_memory_and_useful_prefix() {
    let prior="Old requested quotation. ".repeat(800);
    let prefix="Useful acknowledged current prefix.\n";
    let partial=format!("data: {}\n\n",json!({"choices":[{"index":0,"delta":{"content":prefix}}]}));
    let script=Script::new(vec![Frame::sse(tool_reply(Wire::Chat,&[("write","write_file",json!({"path":"landed.txt","content":"landed-once"}))])),Frame::sse(partial+&reply(Wire::Chat,&loops(),false,false)),Frame::sse(reply(Wire::Chat,"next",false,false))]);
    let peer=Peer::start(script.clone()).await;
    let root=tempfile::tempdir().unwrap();profile(root.path());
    std::fs::write(root.path().join("SOUL.md"),"Synthetic soul").unwrap();
    std::fs::create_dir(root.path().join("memories")).unwrap();
    std::fs::write(root.path().join("memories/MEMORY.md"),"Synthetic memory").unwrap();
    std::fs::write(root.path().join("memories/USER.md"),"Synthetic user").unwrap();
    let mut session=Session::open(root.path()).unwrap();
    session.record_turn(serde_json::from_value(json!({"prompt":"older synthetic prompt","model":"fixture","entries":[{"role":"assistant","text":prior,"calls":[]}],"status":{"state":"complete"}})).unwrap()).unwrap();
    let old=session.history().turns[0].clone();
    run(&mut session,config(&peer,Wire::Chat)).await;
    let raw=session.history().clone();
    assert_eq!(raw.turns[0],old);
    assert!(raw.turns[1].accepted_view().entries.iter().any(|e|matches!(e,Entry::Assistant{text,..} if text.contains(prefix))));
    assert_eq!(std::fs::read_to_string(root.path().join("workspace/landed.txt")).unwrap(),"landed-once");
    drop(session);
    let mut reopened=Session::open(root.path()).unwrap();
    assert_eq!(reopened.history(),&raw);
    run(&mut reopened,config(&peer,Wire::Chat)).await;
    let request=script.requests.lock().unwrap().last().unwrap().to_string();
    assert!(request.contains(prefix.trim()));assert!(!request.contains("I will re-check"));
    for (name,expected) in [("SOUL.md","Synthetic soul"),("memories/MEMORY.md","Synthetic memory"),("memories/USER.md","Synthetic user")] {assert_eq!(std::fs::read_to_string(root.path().join(name)).unwrap(),expected);}
}
#[tokio::test]
async fn cancelled_partial_is_safe_and_next_turn_is_fresh() {
    for repeated in [false,true] {
        let prefix="Useful prefix.\n";
        let tail=if repeated {"same repeated tail\n".repeat(80)}else{"ordinary incomplete response".into()};
        let text=prefix.to_owned()+&tail;
        let body=format!("data: {}\n\n",json!({"choices":[{"index":0,"delta":{"content":text}}]}));
        let script=Script::new(vec![Frame::sse(body).held(),Frame::sse(reply(Wire::Chat,"new turn",false,false))]);
        let peer=Peer::start(script.clone()).await;let root=tempfile::tempdir().unwrap();profile(root.path());
        let mut session=Session::open(root.path()).unwrap();let cancel=CancellationToken::new();let stop=cancel.clone();
        let (events,inbox)=async_channel::unbounded();
        // Borrow the receiver so completing this controller cannot close the turn's event sink.
        let controller=async {while let Ok(event)=inbox.recv().await {if matches!(event,Event::Text(ref s) if s.contains(prefix)) {stop.cancel();break;}}};
        let (outcome,())=tokio::join!(session.turn(config(&peer,Wire::Chat),"cancel fixture".into(),events,cancel),controller);outcome.unwrap();
        assert_eq!(session.history().turns[0].status,Status::Interrupted);
        assert_eq!(session.history().turns[0].guards.guard_output.is_some(),repeated);
        run(&mut session,config(&peer,Wire::Chat)).await;
        assert_eq!(session.history().turns[1].status,Status::Complete);
        let sent=script.requests.lock().unwrap().last().unwrap().to_string();
        assert_eq!(sent.contains("same repeated tail"),false);assert!(sent.contains("Useful prefix"));
    }
}


fn single_delta_text() -> (String, String) {
    let prefix = (0..180).map(|i| format!("Useful distinct observation {i:04} 🧭: this earlier work remains available.\n")).collect::<String>();
    let unit = (0..80).map(|i| format!("recurring-unit-{i:03}🧭 ")).collect::<String>();
    let text = format!("{prefix}{}REJECTED_SINGLE_DELTA_END_🧭", format!("{unit}\n").repeat(120));
    (prefix, text)
}

fn single_delta_frame(wire: Wire, text: &str, reasoning: bool, final_only: bool) -> Frame {
    if matches!(wire, Wire::Chat) {
        // Usage is parsed on the very event whose emit is rejected, not a later unread trailer.
        let delta = if reasoning { json!({"reasoning_content":text}) } else { json!({"content":text}) };
        Frame::sse(format!("data: {}\n\ndata: [DONE]\n\n", json!({"choices":[{"index":0,"delta":delta,"finish_reason":"stop"}],"usage":{"prompt_tokens":37,"completion_tokens":11}})))
    } else {
        Frame::sse(reply(wire, text, reasoning, final_only))
    }
}

#[tokio::test]
async fn single_delta_retains_exact_raw_entry_without_rejected_live_text() {
    use mercury_engine::{loop_guard::{GuardAction, GuardCode, OutputChannel, OUTPUT_NOTICE}, usage};
    for wire in Wire::ALL {
        for reasoning in [false, true] {
            for final_only in [false, true] {
                let diagnostic_started = std::time::Instant::now();
                eprintln!("[output-deadline] case=single wire={wire:?} reasoning={reasoning} final_only={final_only} stage=subcase-begin");
                let (prefix, text) = single_delta_text();
                let script = Script::traced(vec![
                    Frame::sse(tool_reply(wire, &[("landed", "write_file", json!({"path":"delta-entry.txt","content":"landed-once"}))])),
                    single_delta_frame(wire, &text, reasoning, final_only),
                    Frame::sse(reply(wire, "fresh response", false, false)),
                ]);
                let peer = Peer::start(script.clone()).await;
                let secondary = Script::traced(vec![Frame::sse(reply(wire, "unexpected fallback", false, false))]);
                let backup = Peer::start(secondary.clone()).await;
                let root = tempfile::tempdir().unwrap(); profile(root.path()); fallback(root.path(), &backup, wire);
                let mut session = Session::open(root.path()).unwrap();
                session.record_turn(serde_json::from_value(json!({"prompt":"older prompt","model":"fixture","entries":[{"role":"assistant","text":"Prior raw quotation 🧭","calls":[]}],"status":{"state":"complete"}})).unwrap()).unwrap();
                let prior = session.history().clone();
                eprintln!("[output-deadline] case=single stage=guarded-begin elapsed_ms={}",diagnostic_started.elapsed().as_millis());
                let events = run(&mut session, config(&peer, wire)).await;
                eprintln!("[output-deadline] case=single stage=guarded-return elapsed_ms={} sends={} events={}",diagnostic_started.elapsed().as_millis(),script.sends(),events.len());
                assert_eq!(script.sends(), 2, "one tool round and one output; no automatic retry");
                assert_eq!(secondary.sends(), 0);
                assert_route(&script, wire, "guard-fixture", 2);
                let turn = &session.history().turns[1];
                assert_eq!(&session.history().turns[..1], prior.turns.as_slice());
                assert!(matches!(&turn.status, Status::Failed(_)));
                let receipt = turn.guards.guard_output.as_ref().expect("typed output receipt");
                assert_eq!(receipt.code, GuardCode::OutputRepetition);
                assert_eq!(receipt.action, GuardAction::StopOutput);
                assert_eq!(receipt.entry_index, 2, "the failed piece belongs after the real tool result");
                let channel = if !reasoning { OutputChannel::Visible } else if matches!(wire, Wire::Responses) { OutputChannel::ReasoningDetails } else { OutputChannel::Reasoning };
                assert_eq!(receipt.channel, Some(channel));
                let Entry::Assistant {text: raw, calls, continuation} = &turn.entries[2] else { panic!("missing bound raw assistant"); };
                assert_eq!(raw, if reasoning { "" } else { &text });
                assert!(calls.is_empty() && continuation.is_none());
                assert!(matches!(&turn.entries[0], Entry::Assistant {text, calls, ..} if text.is_empty() && calls.len() == 1));
                assert!(matches!(&turn.entries[1], Entry::Tool {..}));
                let accepted = turn.accepted_view();
                let Entry::Assistant {text: shown, ..} = &accepted.entries[2] else { panic!("missing accepted assistant"); };
                let keep = receipt.replay_keep_bytes.unwrap();
                assert!(raw.is_char_boundary(keep));
                assert_eq!(shown, &format!("{}\n\n[{OUTPUT_NOTICE}]", &raw[..keep]));
                if reasoning {
                    assert_eq!(keep, 0);
                } else {
                    assert!(keep >= prefix.len() && keep < text.len());
                    assert!(shown.starts_with(&prefix));
                }
                assert!(!shown.contains("REJECTED_SINGLE_DELTA_END_"));
                assert!(!events.iter().any(|event| matches!(event, Event::Text(text) if !text.is_empty())), "the rejected single piece must never be sent before its guard");
                let receipts: Vec<_> = events.iter().filter_map(|event| if let Event::LoopGuard(receipt) = event { Some(receipt) } else { None }).collect();
                assert_eq!(receipts, vec![receipt]);
                let expected_usage = match wire {
                    Wire::Chat => Some(usage::Usage {input:37, output:11, cache_read:0, cache_write:0}),
                    Wire::Messages => Some(usage::Usage {input:1, output:0, cache_read:0, cache_write:0}),
                    Wire::Responses if final_only => Some(usage::Usage {input:1, output:1, cache_read:0, cache_write:0}),
                    Wire::Responses => None, // The usage-bearing completion was never consumed.
                };
                let records = usage::read(root.path()).unwrap();
                assert_eq!(records.len(), usize::from(expected_usage.is_some()));
                if let Some(usage) = expected_usage {
                    assert_eq!(records[0].usage, usage); assert_eq!(records[0].turn, 1);
                    assert_eq!(records[0].model, "guard-fixture");
                    assert_eq!(records[0].route, session.effective_route().unwrap().provider);
                }
                let bills: Vec<_> = events.iter().filter_map(|event| if let Event::Usage(record) = event { Some(record.clone()) } else { None }).collect();
                assert_eq!(bills, records);
                assert_eq!(std::fs::read_to_string(root.path().join("workspace/delta-entry.txt")).unwrap(), "landed-once");
                let raw_history = session.history().clone(); drop(session);
                let mut reopened = Session::open(root.path()).unwrap();
                assert_eq!(reopened.history(), &raw_history);
                assert_eq!(usage::read(root.path()).unwrap(), records);
                eprintln!("[output-deadline] case=single stage=fresh-begin elapsed_ms={}",diagnostic_started.elapsed().as_millis());
                run(&mut reopened, config(&peer, wire)).await;
                eprintln!("[output-deadline] case=single stage=fresh-return elapsed_ms={} sends={}",diagnostic_started.elapsed().as_millis(),script.sends());
                assert_eq!(&reopened.history().turns[..2], raw_history.turns.as_slice(), "drain once, never rewrite the prior raw entry");
                assert_eq!(reopened.history().turns[2].status, Status::Complete);
                assert!(matches!(&reopened.history().turns[2].entries[0], Entry::Assistant {text, ..} if text.starts_with("fresh response") && !text.contains("REJECTED_SINGLE_DELTA_END_")));
                let requests = script.requests.lock().unwrap();
                let replay = requests[2]["body"].to_string();
                assert!(replay.contains(OUTPUT_NOTICE));
                assert_eq!(replay.contains("Useful distinct observation 0000"), !reasoning);
                assert!(!replay.contains("REJECTED_SINGLE_DELTA_END_"));
                drop(requests);
                assert_eq!(script.sends(), 3); assert_eq!(secondary.sends(), 0);
                eprintln!("[output-deadline] case=single wire={wire:?} reasoning={reasoning} final_only={final_only} stage=subcase-complete elapsed_ms={}",diagnostic_started.elapsed().as_millis());
            }
        }
    }
}


fn partial_delta(wire: Wire, text: &str) -> String {
    let events = match wire {
        Wire::Chat => vec![json!({"choices":[{"index":0,"delta":{"content":text},"finish_reason":null}]})],
        Wire::Messages => vec![
            json!({"type":"message_start","message":{"role":"assistant"}}),
            json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}),
            json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":text}}),
        ],
        Wire::Responses => vec![json!({"type":"response.output_text.delta","output_index":0,"content_index":0,"delta":text})],
    };
    events.into_iter().map(|event| format!("data: {event}\n\n")).collect()
}

#[tokio::test]
async fn finalized_visible_delta_is_not_retained_twice() {
    for wire in Wire::ALL {
        // At 16k the distinct-line veto applies; degeneration is established only at EOF.
        let prefix = support::prose(180);
        let text = format!("{prefix}{}", "FINALIZE_🧭 repeated visible line.\n".repeat(500));
        assert!((16_000..32_000).contains(&text.chars().count()));
        let script = Script::new(vec![Frame::sse(reply(wire, &text, false, false))]);
        let peer = Peer::start(script.clone()).await; let root = tempfile::tempdir().unwrap(); profile(root.path());
        let mut session = Session::open(root.path()).unwrap();
        let events = run(&mut session, config(&peer, wire)).await;
        let turn = &session.history().turns[0];
        assert!(matches!(&turn.status, Status::Failed(_)));
        let receipt = turn.guards.guard_output.as_ref().expect("EOF output stop"); assert_eq!(receipt.entry_index, 0);
        let expected = if matches!(wire, Wire::Responses) { text } else { text + "Done" };
        assert!(matches!(&turn.entries[0], Entry::Assistant {text, ..} if text == &expected));
        let delivered: String = events.iter().filter_map(|event| if let Event::Text(text) = event { Some(text.as_str()) } else { None }).collect();
        assert_eq!(delivered, expected, "each earlier guard-approved piece is already raw");
        assert_eq!(events.iter().filter(|event| matches!(event, Event::LoopGuard(_))).count(), 1);
        assert_eq!(script.sends(), 1);
        let raw = session.history().clone(); drop(session);
        assert_eq!(Session::open(root.path()).unwrap().history(), &raw);
    }
}

#[tokio::test]
async fn cancelled_visible_delta_is_not_retained_twice_or_leaked_to_next_turn() {
    for wire in Wire::ALL {
        let text = format!("Useful partial UTF-8 🧭 prefix.\n{}", "cancel repeated visible line.\n".repeat(80));
        assert!((400..16_000).contains(&text.chars().count()));
        let (frame, witness) = Frame::sse(partial_delta(wire, &text)).held_with_witness();
        let script = Script::new(vec![frame, Frame::sse(reply(wire, "fresh after cancel", false, false))]);
        let peer = Peer::start(script.clone()).await; let root = tempfile::tempdir().unwrap(); profile(root.path());
        let mut session = Session::open(root.path()).unwrap();
        let cancel = CancellationToken::new(); let stop = cancel.clone();
        let (events, inbox) = async_channel::unbounded();
        let controller = async {
            let mut received = Vec::new();
            while let Ok(event) = inbox.recv().await {
                let delivered = matches!(&event, Event::Text(value) if value == &text);
                received.push(event);
                if delivered { stop.cancel(); break; }
            }
            received
        };
        let (result, mut received) = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            tokio::join!(session.turn(config(&peer, wire), "cancel after physical delta".into(), events, cancel), controller)
        }).await.expect("partial cancellation deadline"); result.unwrap();
        received.extend(std::iter::from_fn(|| inbox.try_recv().ok()));
        let turn = &session.history().turns[0];
        assert_eq!(turn.status, Status::Interrupted);
        assert_eq!(turn.guards.guard_output.as_ref().expect("interrupted output stop").entry_index, 0);
        assert!(matches!(&turn.entries[0], Entry::Assistant {text: raw, ..} if raw == &text));
        assert_eq!(received.iter().filter(|event| matches!(event, Event::LoopGuard(_))).count(), 1);
        assert!(mercury_engine::usage::read(root.path()).unwrap().is_empty());
        tokio::time::timeout(std::time::Duration::from_secs(5), witness.dropped.acquire()).await.expect("cancelled response dropped").unwrap().forget();
        assert_eq!(witness.drops.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(witness.tail_reads.load(std::sync::atomic::Ordering::SeqCst), 0);
        let raw = session.history().clone(); drop(session);
        let mut reopened = Session::open(root.path()).unwrap(); assert_eq!(reopened.history(), &raw);
        run(&mut reopened, config(&peer, wire)).await;
        assert_eq!(reopened.history().turns[0], raw.turns[0]);
        assert_eq!(reopened.history().turns[1].status, Status::Complete);
        assert!(matches!(&reopened.history().turns[1].entries[0], Entry::Assistant {text, ..} if text.starts_with("fresh after cancel") && !text.contains("cancel repeated")));
        assert_eq!(script.sends(), 2);
    }
}

#[tokio::test]
async fn redirected_request_retains_failed_piece_on_its_original_entry_only() {
    let diagnostic_started = std::time::Instant::now();
    eprintln!("[output-deadline] case=redirect wire=Chat stage=subcase-begin");
    let prefix = "Accepted before redirect 🧭.\n";
    let (_, text) = single_delta_text();
    let (held, witness) = Frame::sse(partial_delta(Wire::Chat, prefix)).held_with_witness();
    let script = Script::traced(vec![held, single_delta_frame(Wire::Chat, &text, false, false), Frame::sse(reply(Wire::Chat, "fresh after redirect", false, false))]);
    let peer = Peer::start(script.clone()).await; let root = tempfile::tempdir().unwrap(); profile(root.path());
    let mut session = Session::open(root.path()).unwrap();
    let (events, inbox) = async_channel::unbounded(); let (corrections, correction_inbox) = async_channel::unbounded();
    let controls = mercury_engine::TurnControls {corrections:Some(correction_inbox), ..Default::default()};
    let controller = async {
        eprintln!("[output-deadline] case=redirect stage=controller-start");
        let mut received = Vec::new();
        while let Ok(event) = inbox.recv().await {
            let delivered = matches!(&event, Event::Text(text) if text == prefix);
            eprintln!("[output-deadline] case=redirect stage=controller-event elapsed_ms={} {} prefix_match={delivered}",diagnostic_started.elapsed().as_millis(),output_deadline_event(&event));
            received.push(event);
            if delivered {
                eprintln!("[output-deadline] case=redirect stage=correction-send");
                corrections.send(mercury_engine::TurnCorrection::Redirect("Redirect to the new request".into())).await.unwrap();
                eprintln!("[output-deadline] case=redirect stage=correction-sent");
                break;
            }
        }
        eprintln!("[output-deadline] case=redirect stage=controller-return elapsed_ms={}",diagnostic_started.elapsed().as_millis());
        received
    };
    let joined = tokio::time::timeout(std::time::Duration::from_secs(30), async {
        let turn = async {
            eprintln!("[output-deadline] case=redirect stage=turn-begin");
            let result = session.run_controlled_turn(config(&peer, Wire::Chat), Default::default(), "redirect fixture".into(), vec![], events, CancellationToken::new(), controls).await;
            eprintln!("[output-deadline] case=redirect stage=turn-return elapsed_ms={} ok={}",diagnostic_started.elapsed().as_millis(),result.is_ok());
            result
        };
        tokio::join!(turn, controller)
    }).await;
    eprintln!("[output-deadline] case=redirect stage=join-return elapsed_ms={} timed_out={} buffered_events={} turns={}",diagnostic_started.elapsed().as_millis(),joined.is_err(),inbox.len(),session.history().turns.len());
    if joined.is_err() {
        while let Ok(event)=inbox.try_recv() { eprintln!("[output-deadline] timeout-event {}",output_deadline_event(&event)); }
    }
    let (result, mut received) = joined.expect("redirect deadline"); result.unwrap();
    received.extend(std::iter::from_fn(|| inbox.try_recv().ok()));
    let turn = &session.history().turns[0];
    assert!(matches!(&turn.status, Status::Failed(_)));
    assert_eq!(turn.guards.guard_output.as_ref().expect("redirected request stop").entry_index, 2);
    assert!(matches!(&turn.entries[0], Entry::Assistant {text, ..} if text == prefix));
    assert!(matches!(&turn.entries[1], Entry::User {text} if text == "Redirect to the new request"));
    assert!(matches!(&turn.entries[2], Entry::Assistant {text: raw, ..} if raw == &text));
    let live: String = received.iter().filter_map(|event| if let Event::Text(text) = event { Some(text.as_str()) } else { None }).collect();
    assert_eq!(live, prefix);
    assert_eq!(received.iter().filter(|event| matches!(event, Event::LoopGuard(_))).count(), 1);
    let records = mercury_engine::usage::read(root.path()).unwrap(); assert_eq!(records.len(), 1);
    let emitted: Vec<_> = received.iter().filter_map(|event| if let Event::Usage(record) = event { Some(record.clone()) } else { None }).collect(); assert_eq!(emitted, records);
    assert_eq!(script.sends(), 2);
    tokio::time::timeout(std::time::Duration::from_secs(5), witness.dropped.acquire()).await.expect("redirected response dropped").unwrap().forget();
    assert_eq!(witness.drops.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert_eq!(witness.tail_reads.load(std::sync::atomic::Ordering::SeqCst), 0);
    let raw_turn = turn.clone();
    // The admitted-turn caller owns terminal commit. A following ordinary turn publishes both.
    eprintln!("[output-deadline] case=redirect stage=fresh-begin elapsed_ms={}",diagnostic_started.elapsed().as_millis());
    run(&mut session, config(&peer, Wire::Chat)).await;
    eprintln!("[output-deadline] case=redirect stage=fresh-return elapsed_ms={}",diagnostic_started.elapsed().as_millis());
    assert_eq!(session.history().turns[0], raw_turn);
    assert_eq!(session.history().turns[1].status, Status::Complete);
    assert_eq!(script.sends(), 3);
    assert_eq!(mercury_engine::usage::read(root.path()).unwrap(), records);
    let raw = session.history().clone(); drop(session);
    assert_eq!(Session::open(root.path()).unwrap().history(), &raw);
}
