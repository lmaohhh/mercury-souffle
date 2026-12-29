//! Request-local watch ownership. The turn retains a slot when its future is dropped.
use crate::loop_guard::output::{AttemptOutputGuard, OutputLoop};
use crate::loop_guard::OutputChannel;
use std::sync::{Arc, Mutex};

#[derive(Clone, Default)]
pub(crate) struct OutputSlot(Arc<Mutex<AttemptOutputGuard>>);
tokio::task_local! { static CURRENT: OutputSlot; }

impl OutputSlot {
    pub fn current() -> Self { CURRENT.try_with(Clone::clone).unwrap_or_default() }
    pub async fn scope<F: std::future::Future>(&self, future: F) -> F::Output { CURRENT.scope(self.clone(), future).await }
    pub fn bind(&self, entry: usize, visible_offset: usize) {
        let mut slot = self.0.lock().expect("output guard poisoned");
        if slot.detected.is_none() { slot.entry = entry; slot.visible_offset = visible_offset; }
    }
    pub fn begin(&self) -> Result<(), OutputLoop> { self.0.lock().expect("output guard poisoned").begin() }
    pub fn push(&self, channel: OutputChannel, text: &str) -> Result<(), OutputLoop> { self.0.lock().expect("output guard poisoned").push(channel, text) }
    pub fn finish(&self, interrupted: bool) -> Result<(), OutputLoop> { self.0.lock().expect("output guard poisoned").finish(interrupted) }
    pub fn usage(&self, usage: Option<crate::usage::Usage>) {
        let mut slot = self.0.lock().expect("output guard poisoned");
        slot.usage = usage;
        if let Some(error) = slot.detected.as_mut() { error.usage = usage; }
    }
    pub fn take(&self) -> Option<OutputLoop> { self.0.lock().expect("output guard poisoned").detected.take() }
}
