//! Temporary debug-only, opt-in consuming-boundary metadata. No provider content.
#![cfg(debug_assertions)]
use std::{
    io::{self, Write},
    sync::{Arc, atomic::{AtomicUsize, Ordering::Relaxed}},
    time::Instant,
};

static NEXT_STREAM: AtomicUsize = AtomicUsize::new(1);

#[derive(Clone)]
pub(super) struct Progress(Option<Arc<State>>);

struct State {
    id: usize,
    protocol: u8,
    started: Instant,
    chunks: AtomicUsize,
    bytes: AtomicUsize,
    events: AtomicUsize,
    event_bytes: AtomicUsize,
    entered: AtomicUsize,
    returned: AtomicUsize,
    piece_bytes: AtomicUsize,
    stage: AtomicUsize,
}

impl Progress {
    pub(super) fn new(protocol: u8) -> Self {
        if std::env::var_os("MERCURY_OUTPUT_PROGRESS").as_deref() != Some(std::ffi::OsStr::new("1")) {
            return Self(None);
        }
        let state = Arc::new(State {
            id: NEXT_STREAM.fetch_add(1, Relaxed), protocol, started: Instant::now(),
            chunks: AtomicUsize::new(0), bytes: AtomicUsize::new(0),
            events: AtomicUsize::new(0), event_bytes: AtomicUsize::new(0),
            entered: AtomicUsize::new(0), returned: AtomicUsize::new(0),
            piece_bytes: AtomicUsize::new(0), stage: AtomicUsize::new(0),
        });
        let _ = writeln!(io::stderr().lock(),
            "[output-progress] stream={} protocol={} stage=start elapsed_us={}",
            state.id, state.protocol, state.started.elapsed().as_micros());
        Self(Some(state))
    }

    pub(super) fn chunk(&self, bytes: usize) {
        if let Some(state) = &self.0 {
            state.chunks.fetch_add(1, Relaxed);
            state.bytes.fetch_add(bytes, Relaxed);
            state.stage.store(1, Relaxed);
        }
    }

    pub(super) fn event(&self, data_bytes: usize) {
        if let Some(state) = &self.0 {
            let events = state.events.fetch_add(1, Relaxed).wrapping_add(1);
            state.event_bytes.store(data_bytes, Relaxed);
            state.stage.store(2, Relaxed);
            let _ = writeln!(io::stderr().lock(),
                "[output-progress] stream={} protocol={} stage=sse-event elapsed_us={} events={} data_bytes={} chunks={} bytes={}",
                state.id, state.protocol, state.started.elapsed().as_micros(), events, data_bytes,
                state.chunks.load(Relaxed), state.bytes.load(Relaxed));
        }
    }

    pub(super) fn guard_enter(&self, cache_refresh: bool, piece_bytes: usize) -> Option<Instant> {
        let state = self.0.as_ref()?;
        let sequence = state.entered.fetch_add(1, Relaxed).wrapping_add(1);
        state.piece_bytes.store(piece_bytes, Relaxed);
        state.stage.store(3, Relaxed);
        let operation = if cache_refresh { "push" } else { "push_visible" };
        let _ = writeln!(io::stderr().lock(),
            "[output-progress] stream={} protocol={} stage=guard-enter channel=visible elapsed_us={} guard={} operation={} piece_bytes={}",
            state.id, state.protocol, state.started.elapsed().as_micros(), sequence, operation, piece_bytes);
        Some(Instant::now())
    }

    pub(super) fn guard_return(&self, entered: Option<Instant>, rejected: bool) {
        if let (Some(state), Some(entered)) = (&self.0, entered) {
            let guard_us = entered.elapsed().as_micros();
            let sequence = state.returned.fetch_add(1, Relaxed).wrapping_add(1);
            state.stage.store(4, Relaxed);
            let _ = writeln!(io::stderr().lock(),
                "[output-progress] stream={} protocol={} stage=guard-return channel=visible elapsed_us={} guard={} rejected={} guard_us={}",
                state.id, state.protocol, state.started.elapsed().as_micros(), sequence, rejected, guard_us);
        }
    }
}

impl Drop for State {
    fn drop(&mut self) {
        let entered = self.entered.load(Relaxed);
        let returned = self.returned.load(Relaxed);
        let stage = match self.stage.load(Relaxed) {
            0 => "start", 1 => "client-bytes", 2 => "sse-event",
            3 => "guard-enter", _ => "guard-return",
        };
        let _ = writeln!(io::stderr().lock(),
            "[output-progress] stream={} protocol={} stage=drop elapsed_us={} last={} chunks={} bytes={} events={} last_event_data_bytes={} guard_entered={} guard_returned={} guard_inflight={} last_piece_bytes={}",
            self.id, self.protocol, self.started.elapsed().as_micros(), stage,
            self.chunks.load(Relaxed), self.bytes.load(Relaxed), self.events.load(Relaxed),
            self.event_bytes.load(Relaxed), entered, returned, entered != returned,
            self.piece_bytes.load(Relaxed));
    }
}
