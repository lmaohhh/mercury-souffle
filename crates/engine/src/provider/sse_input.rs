//! Frame byte consumption, not SSE semantics. The locked decoder reparses an
//! unfinished physical line on every input/repoll. Give it complete lines plus
//! bounded lookahead; leave fields, UTF-8 errors, BOM, dispatch and EOF to it.
use eventsource_stream::{EventStreamError, Eventsource};
use futures_util::Stream;
use std::{pin::Pin, task::{Context, Poll}};

const BYTE_QUANTUM: usize = 16 * 1024;
const ITEM_QUANTUM: usize = 64;

pub(super) fn events<S, B, E>(source: S) -> impl Stream<Item = Result<eventsource_stream::Event, EventStreamError<E>>>
where
    S: Stream<Item = Result<B, E>>,
    B: AsRef<[u8]> + Unpin,
{
    Lines::new(source).eventsource()
}

struct Lines<S, B> {
    source: Pin<Box<S>>,
    chunk: Option<B>,
    offset: usize,
    line: Vec<u8>,
    // First scalar preserves the dependency's first-string/BOM behavior.
    // After CR, one complete scalar resolves streaming CRLF without retaining
    // a long incomplete line inside the decoder across Pending/repolls.
    lookahead: Option<usize>,
    ended: bool,
    turn_bytes: usize,
    turn_items: usize,
    #[cfg(test)]
    inspected: usize,
    #[cfg(test)]
    lookahead_work: usize,
}

impl<S, B> Lines<S, B> {
    fn new(source: S) -> Self {
        Self {
            source: Box::pin(source), chunk: None, offset: 0, line: Vec::new(),
            lookahead: Some(0), ended: false, turn_bytes: 0, turn_items: 0,
            #[cfg(test)]
            inspected: 0,
            #[cfg(test)]
            lookahead_work: 0,
        }
    }

    fn push(&mut self, byte: u8) -> bool {
        self.line.push(byte);
        #[cfg(test)]
        { self.inspected += 1; }
        if byte == b'\n' {
            self.lookahead = None;
            return true;
        }
        if let Some(start) = self.lookahead {
            let suffix = &self.line[start..];
            #[cfg(test)]
            { self.lookahead_work += suffix.len(); }
            // This suffix is at most one UTF-8 scalar (four bytes). A definite
            // invalid byte ends probing; the unchanged decoder owns its error.
            match std::str::from_utf8(suffix) {
                Ok(_) => {
                    self.lookahead = (byte == b'\r').then_some(0);
                    return true;
                }
                Err(error) if error.error_len().is_none() => return false,
                Err(_) => self.lookahead = None,
            }
        }
        if byte == b'\r' {
            self.lookahead = Some(self.line.len());
        }
        false
    }

    fn reset_quantum(&mut self) {
        self.turn_bytes = 0;
        self.turn_items = 0;
    }
}

impl<S, B, E> Stream for Lines<S, B>
where
    S: Stream<Item = Result<B, E>>,
    B: AsRef<[u8]> + Unpin,
{
    type Item = Result<Vec<u8>, E>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        if this.ended {
            return Poll::Ready(None);
        }
        loop {
            // Persist across Ready lines: the decoder may poll us repeatedly
            // for comments/empty events during one outer poll.
            if this.turn_bytes >= BYTE_QUANTUM || this.turn_items >= ITEM_QUANTUM {
                this.reset_quantum();
                cx.waker().wake_by_ref();
                return Poll::Pending;
            }
            if let Some(chunk) = &this.chunk {
                if this.offset < chunk.as_ref().len() {
                    let byte = chunk.as_ref()[this.offset];
                    this.offset += 1;
                    this.turn_bytes += 1;
                    if this.push(byte) {
                        return Poll::Ready(Some(Ok(std::mem::take(&mut this.line))));
                    }
                    continue;
                }
            }
            this.chunk = None;
            this.offset = 0;
            match this.source.as_mut().poll_next(cx) {
                Poll::Ready(Some(Ok(chunk))) => {
                    this.turn_items += 1;
                    this.chunk = Some(chunk);
                }
                // Held bytes contain no dispatchable line. Errors pass through
                // before later source items; keep bytes for recovery/EOF, not E.
                Poll::Ready(Some(Err(error))) => {
                    this.turn_items += 1;
                    return Poll::Ready(Some(Err(error)));
                }
                Poll::Ready(None) => {
                    this.ended = true;
                    return if this.line.is_empty() { Poll::Ready(None) }
                        else { Poll::Ready(Some(Ok(std::mem::take(&mut this.line)))) };
                }
                Poll::Pending => {
                    this.reset_quantum();
                    return Poll::Pending;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
