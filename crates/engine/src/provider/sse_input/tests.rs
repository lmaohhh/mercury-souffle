use super::*;
use futures_util::{StreamExt, stream};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex, atomic::{AtomicUsize, Ordering}},
    task::{Wake, Waker},
};

type Item = Result<Vec<u8>, u32>;
type Decoded = Result<eventsource_stream::Event, eventsource_stream::EventStreamError<u32>>;

fn parts(body: &[u8], width: usize) -> Vec<Item> {
    body.chunks(width).map(|part| Ok(part.to_vec())).collect()
}

async fn compare(items: Vec<Item>) -> Vec<Decoded> {
    // The locked dependency itself is the differential oracle, not another parser.
    let expected = stream::iter(items.clone()).eventsource().collect::<Vec<_>>().await;
    let actual = events(stream::iter(items)).collect::<Vec<_>>().await;
    assert_eq!(actual, expected);
    actual
}

#[tokio::test]
async fn all_splits_keep_fields_utf8_crlf_and_eof_exact() {
    let fixtures: &[&[u8]] = &[
        b"", b"data", b"data: missing blank\n", b"data: trailing cr\r",
        b"data: x\r\r", b"data: x\r\rx", b"data: x\r\r\n",
        b":comment\r\n\r\ndata\r\n\r\n",
        b"id: old\nevent: named\nretry: +2\ndata: one\ndata:  two\n\ndata: next\n\n",
        b"id: keep\ndata: one\n\nid: bad\0id\nretry: 18446744073709551616\ndata:\n\n",
        "data: 🧭\r\r🦀no-newline".as_bytes(),
        "data: café\r\ndata: 🧭\n\ndata: [DONE]\n\n".as_bytes(),
        b"data: good\n\n\xffbad\n\ndata: unseen\n\n",
        b"data: before\n\n\xf0\x9f", b"data: x\r\r\xf0\x9f",
    ];
    for body in fixtures {
        for split in 0..=body.len() {
            compare(vec![Ok(body[..split].to_vec()), Ok(Vec::new()), Ok(body[split..].to_vec())]).await;
        }
        for width in 1..=7 {
            compare(parts(body, width)).await;
        }
    }
    let literal = compare(parts(b"id: k\nevent: e\nretry: 17\ndata: a\ndata:  b\n\n", 1)).await;
    let event = literal[0].as_ref().unwrap();
    assert_eq!((&*event.id, &*event.event, &*event.data), ("k", "e", "a\n b"));
    assert_eq!(event.retry, Some(std::time::Duration::from_millis(17)));
}

#[tokio::test]
async fn errors_continue_in_order_with_exact_owned_utf8_error() {
    let body = "id: remembered\ndata: first\n\ndata: 🧭\r\r🦀tail".as_bytes();
    for split in 0..=body.len() {
        let mut items = parts(&body[..split], 1);
        items.extend([Err(41), Err(42)]);
        items.extend(parts(&body[split..], 1));
        compare(items).await;
    }
    let decoded = compare(vec![
        Ok(b"data: first\n\ndata: held".to_vec()), Err(7),
        Ok(b"\n\n\xffbad".to_vec()), Err(8), Ok(b"\n\n".to_vec()),
    ]).await;
    assert_eq!(decoded[0].as_ref().unwrap().data, "first");
    assert!(matches!(decoded[1], Err(eventsource_stream::EventStreamError::Transport(7))));
    assert_eq!(decoded[2].as_ref().unwrap().data, "held");
    assert!(matches!(decoded[3], Err(eventsource_stream::EventStreamError::Transport(8))));
    match &decoded[4] {
        Err(eventsource_stream::EventStreamError::Utf8(error)) => {
            assert_eq!(error.as_bytes(), b"\xffbad\n\n");
            assert_eq!(error.utf8_error().valid_up_to(), 0);
        }
        other => panic!("expected exact UTF-8 error, got {other:?}"),
    }
}

#[tokio::test]
async fn bom_hazard_is_preserved_not_repaired() {
    use futures_util::FutureExt;
    for width in 1..=7 {
        let items = parts("\u{feff}data: x\n\n".as_bytes(), width);
        let old = std::panic::AssertUnwindSafe(stream::iter(items.clone()).eventsource().collect::<Vec<_>>());
        let new = std::panic::AssertUnwindSafe(events(stream::iter(items)).collect::<Vec<_>>());
        assert!(old.catch_unwind().await.is_err());
        assert!(new.catch_unwind().await.is_err());
    }
}

struct CountWake(AtomicUsize);
impl Wake for CountWake {
    fn wake(self: Arc<Self>) { self.0.fetch_add(1, Ordering::SeqCst); }
    fn wake_by_ref(self: &Arc<Self>) { self.0.fetch_add(1, Ordering::SeqCst); }
}

// None is one real Pending followed by a wake, not an EOF.
struct Peer {
    steps: VecDeque<Option<Item>>,
    log: Arc<Mutex<Vec<&'static str>>>,
}
impl Stream for Peer {
    type Item = Item;
    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Item>> {
        self.log.lock().unwrap().push("poll");
        match self.steps.pop_front() {
            Some(Some(item)) => Poll::Ready(Some(item)),
            Some(None) => { cx.waker().wake_by_ref(); Poll::Pending }
            None => Poll::Ready(None),
        }
    }
}
impl Drop for Peer {
    fn drop(&mut self) { self.log.lock().unwrap().push("drop"); }
}
fn peer(steps: Vec<Option<Item>>) -> (Peer, Arc<Mutex<Vec<&'static str>>>) {
    let log = Arc::new(Mutex::new(Vec::new()));
    (Peer { steps: steps.into(), log: log.clone() }, log)
}
fn wake() -> (Arc<CountWake>, Waker) {
    let state = Arc::new(CountWake(AtomicUsize::new(0)));
    let waker = Waker::from(state.clone());
    (state, waker)
}

#[test]
fn drains_events_before_error_without_polling_later_transport() {
    let steps = vec![
        Some(Ok(b"data: first\n\ndata: second\n\n".to_vec())),
        Some(Err(9)), Some(Ok(b"data: later\n\n".to_vec())),
    ];
    let (source, log) = peer(steps);
    let mut decoded = Box::pin(events(source));
    let (_, waker) = wake();
    let mut cx = Context::from_waker(&waker);
    for text in ["first", "second"] {
        let Poll::Ready(Some(Ok(event))) = decoded.as_mut().poll_next(&mut cx) else { panic!("event not drained") };
        assert_eq!(event.data, text);
        assert_eq!(*log.lock().unwrap(), vec!["poll"]);
    }
    assert!(matches!(decoded.as_mut().poll_next(&mut cx), Poll::Ready(Some(Err(eventsource_stream::EventStreamError::Transport(9))))));
    assert_eq!(*log.lock().unwrap(), vec!["poll", "poll"]);
    drop(decoded);
    assert_eq!(*log.lock().unwrap(), vec!["poll", "poll", "drop"]);
}

#[test]
fn pending_cancellation_drops_held_bytes_without_reading_usage() {
    let (source, log) = peer(vec![
        Some(Ok(b"data: unfinished".to_vec())), None,
        Some(Ok(b"\n\ndata: usage-must-stay-unread\n\n".to_vec())),
    ]);
    let mut decoded = Box::pin(events(source));
    let (state, waker) = wake();
    let mut cx = Context::from_waker(&waker);
    assert!(decoded.as_mut().poll_next(&mut cx).is_pending());
    assert_eq!(state.0.load(Ordering::SeqCst), 1);
    assert_eq!(*log.lock().unwrap(), vec!["poll", "poll"]);
    drop(decoded);
    assert_eq!(*log.lock().unwrap(), vec!["poll", "poll", "drop"]);
}

#[test]
fn cr_lookahead_dispatches_before_pending_or_eof() {
    let (source, log) = peer(vec![Some(Ok("data: x\r\r🧭tail".as_bytes().to_vec())), None]);
    let mut decoded = Box::pin(events(source));
    let (_, waker) = wake();
    let mut cx = Context::from_waker(&waker);
    let Poll::Ready(Some(Ok(event))) = decoded.as_mut().poll_next(&mut cx) else { panic!("CR event waited for EOF") };
    assert_eq!(event.data, "x");
    assert_eq!(*log.lock().unwrap(), vec!["poll"]);
    drop(decoded);
    assert_eq!(*log.lock().unwrap(), vec!["poll", "drop"]);
}

#[tokio::test]
async fn pending_and_errors_match_the_same_dependency_trace() {
    let steps = vec![
        Some(Ok(b"data: fir".to_vec())), None, Some(Err(4)),
        Some(Ok(b"st\r".to_vec())), None, Some(Ok(b"\n\r".to_vec())),
        None, Some(Ok(b"\ndata: second\n\n".to_vec())), None,
    ];
    let (old, old_log) = peer(steps.clone());
    let (new, new_log) = peer(steps);
    let expected = old.eventsource().collect::<Vec<_>>().await;
    let actual = events(new).collect::<Vec<_>>().await;
    assert_eq!(actual, expected);
    assert_eq!(*new_log.lock().unwrap(), *old_log.lock().unwrap());
}

#[test]
fn bounded_work_yields_and_self_wakes_without_losing_a_chunk() {
    let data = [b"data: ".as_slice(), &vec![b'x'; BYTE_QUANTUM * 2], b"\n\n"].concat();
    let mut gate = Lines::new(stream::iter(parts(&data, 7)));
    let (state, waker) = wake();
    let mut cx = Context::from_waker(&waker);
    let mut output = Vec::new();
    let mut pendings = 0;
    loop {
        let before = gate.inspected;
        match Pin::new(&mut gate).poll_next(&mut cx) {
            Poll::Ready(Some(Ok(chunk))) => output.extend(chunk),
            Poll::Ready(Some(Err(_))) => panic!("unexpected error"),
            Poll::Ready(None) => break,
            Poll::Pending => { pendings += 1; assert_eq!(state.0.load(Ordering::SeqCst), pendings); }
        }
        assert!(gate.inspected - before <= BYTE_QUANTUM);
    }
    assert!(pendings > 0);
    assert_eq!(output, data);
    assert_eq!(gate.inspected, data.len());
    assert!(gate.lookahead_work <= 4 * data.len());
}

#[test]
fn empty_items_and_comment_events_cannot_monopolize_a_poll() {
    for items in [vec![Ok(Vec::new()); ITEM_QUANTUM * 2], parts(&b":x\n".repeat(ITEM_QUANTUM * 2), 3)] {
        let mut decoded = Box::pin(events(stream::iter(items)));
        let (state, waker) = wake();
        let mut cx = Context::from_waker(&waker);
        assert!(decoded.as_mut().poll_next(&mut cx).is_pending());
        assert_eq!(state.0.load(Ordering::SeqCst), 1);
    }
}

#[tokio::test]
async fn one_long_delta_has_linear_source_and_decoder_input_work() {
    // A single genuine delta is retained, never split into multiple SSE events.
    let content = "unique 🧭 ".repeat(24_000);
    let body = format!("data: {}\n\ndata: [DONE]\n\n", serde_json::json!({"choices":[{"delta":{"content":&content}}]}));
    let mut gate = Lines::new(stream::iter(parts(body.as_bytes(), 7)));
    let mut emitted = Vec::new();
    while let Some(item) = gate.next().await { emitted.push(item.unwrap()); }
    assert_eq!(gate.inspected, body.len());
    assert!(gate.lookahead_work <= 4 * body.len());
    assert!(emitted.len() <= 6); // first scalar, physical lines and blank lines only
    assert_eq!(emitted.concat(), body.as_bytes());
    let decoded = events(stream::iter(parts(body.as_bytes(), 7))).collect::<Vec<_>>().await;
    assert_eq!(decoded.len(), 2);
    let value: serde_json::Value = serde_json::from_str(&decoded[0].as_ref().unwrap().data).unwrap();
    assert_eq!(value["choices"][0]["delta"]["content"], content);
    assert_eq!(decoded[1].as_ref().unwrap().data, "[DONE]");
}
