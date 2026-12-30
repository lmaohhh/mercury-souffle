//! Request-local watch ownership. The turn retains a slot when its future is dropped.
use crate::loop_guard::output::{AttemptOutputGuard, OutputLoop};
use crate::loop_guard::OutputChannel;
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct OutputState {
    guard: AttemptOutputGuard,
    raw_entry: Option<usize>,
    rejected_visible: Option<(usize, String)>,
}

#[derive(Clone, Default)]
pub(crate) struct OutputSlot(Arc<Mutex<OutputState>>);
tokio::task_local! { static CURRENT: OutputSlot; }

impl OutputSlot {
    pub fn current() -> Self { CURRENT.try_with(Clone::clone).unwrap_or_default() }
    pub async fn scope<F: std::future::Future>(&self, future: F) -> F::Output { CURRENT.scope(self.clone(), future).await }
    pub fn bind(&self, entry: usize, visible_offset: usize) {
        let mut slot = self.0.lock().expect("output guard poisoned");
        if slot.guard.detected.is_none() {
            slot.guard.prepare(entry, visible_offset);
            slot.raw_entry = Some(entry);
        }
    }
    pub fn begin(&self) -> Result<(), OutputLoop> { self.0.lock().expect("output guard poisoned").guard.begin() }
    pub fn push(&self, channel: OutputChannel, text: &str) -> Result<(), OutputLoop> { self.0.lock().expect("output guard poisoned").guard.push(channel, text) }
    /// Retain only a newly rejected visible piece for its bound native raw entry.
    /// Guard-approved pieces still go straight to the callback without a body copy.
    pub fn push_visible(&self, text: &str) -> Result<(), OutputLoop> {
        let mut slot = self.0.lock().expect("output guard poisoned");
        let fresh = slot.guard.detected.is_none();
        let result = slot.guard.push(OutputChannel::Visible, text);
        if fresh && let Err(error) = &result
            && slot.raw_entry == Some(error.receipt.entry_index)
        {
            slot.rejected_visible = Some((error.receipt.entry_index, text.to_owned()));
        }
        result
    }
    pub fn take_rejected_visible(&self) -> Option<(usize, String)> {
        let mut slot = self.0.lock().expect("output guard poisoned");
        slot.raw_entry = None;
        slot.rejected_visible.take()
    }
    pub fn finish(&self, interrupted: bool) -> Result<(), OutputLoop> { self.0.lock().expect("output guard poisoned").guard.finish(interrupted) }
    pub fn usage(&self, usage: Option<crate::usage::Usage>) {
        let mut slot = self.0.lock().expect("output guard poisoned");
        slot.guard.usage = usage;
        if let Some(error) = slot.guard.detected.as_mut() { error.usage = usage; }
    }
    pub fn take(&self) -> Option<OutputLoop> { self.0.lock().expect("output guard poisoned").guard.detected.take() }
}
