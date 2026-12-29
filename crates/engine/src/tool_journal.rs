//! Bounded cancellation journal. Raw native results belong here, never in detector evidence.
use crate::{ToolCall, loop_guard::tools::Admission};
use serde_json::Value;

pub(crate) enum Phase { NotStarted, Dispatched, Completed(bool,Value) }
pub(crate) struct Slot {
    pub call: ToolCall,
    pub admission: Option<Admission>,
    pub phase: Phase,
    pub observed: bool,
    pub acknowledged: bool,
}
#[derive(Default)]
pub(crate) struct PendingBatch { pub slots: Vec<Slot> }
impl PendingBatch {
    pub fn begin(&mut self, calls: &[ToolCall], admissions: Vec<Option<Admission>>) {
        self.slots = calls.iter().cloned().zip(admissions).map(|(call,admission)| Slot {
            call,admission,phase:Phase::NotStarted,observed:false,acknowledged:false,
        }).collect();
    }
    pub fn dispatched(&mut self, index: usize) { self.slots[index].phase = Phase::Dispatched; }
    pub fn complete(&mut self,index: usize,value: (bool,Value)) { self.slots[index].phase = Phase::Completed(value.0,value.1); }
    pub fn acknowledge(&mut self,id: &str) {
        if let Some(slot) = self.slots.iter_mut().find(|s|s.call.id == id) { slot.acknowledged = true; }
        if self.slots.iter().all(|s|s.acknowledged) { self.slots.clear(); }
    }
}
