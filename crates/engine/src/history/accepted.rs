use super::{Entry, History, Turn};
use std::borrow::Cow;

impl Turn {
    /// A projection, never a mutation of the durable raw transcript. Only receipts issued
    /// for this turn can quarantine a rejected assistant attempt; older turns are not scanned.
    pub fn accepted_view(&self) -> Cow<'_, Self> {
        let Some(receipt) = &self.guards.guard_output else { return Cow::Borrowed(self); };
        let mut accepted = self.clone();
        if let Some(Entry::Assistant { text, calls, continuation }) = accepted.entries.get_mut(receipt.entry_index) {
            let keep = receipt.replay_keep_bytes.unwrap_or(0).min(text.len());
            text.truncate(text.floor_char_boundary(keep));
            text.push_str("\n\n[");
            text.push_str(crate::loop_guard::OUTPUT_NOTICE);
            text.push(']');
            calls.clear();
            *continuation = None;
        }
        Cow::Owned(accepted)
    }
}

impl History {
    pub fn accepted_view(&self) -> Cow<'_, Self> {
        if !self.turns.iter().any(|turn| turn.guards.guard_output.is_some()) { return Cow::Borrowed(self); }
        let mut view = self.clone();
        view.turns = self.turns.iter().map(|turn| turn.accepted_view().into_owned()).collect();
        Cow::Owned(view)
    }
}
