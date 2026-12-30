//! Engine-owned turn/job guard state. No mutex guard crosses an await.
#[cfg(test)]
#[path = "tool_runtime_tests.rs"]
mod tests;
use crate::{ToolCall, loop_guard::{GuardLog, GuardReceipt, tools::{Admission, OutcomeKind, ToolLoopGuard, ToolPolicy}}};
use anyhow::Result;
use serde_json::Value;
use std::{collections::HashMap, sync::{Arc, Mutex}};

/// Receipt publication is owned by the execution coordinator, not guard state.
pub(crate) trait GuardEventSink {
    fn publish_guard(&self, receipt: GuardReceipt);
}

#[derive(Clone)]
pub(crate) struct ToolRuntime(Arc<Mutex<State>>, pub Arc<Mutex<crate::tool_journal::PendingBatch>>);
struct State {
    guard: ToolLoopGuard,
    reply: HashMap<String, Admission>,
    log: GuardLog,
    entry: usize,
}
tokio::task_local! { static CURRENT: ToolRuntime; }

impl ToolRuntime {
    pub fn new(allowance: usize) -> Self {
        Self(Arc::new(Mutex::new(State { guard: ToolLoopGuard::new(allowance),reply:HashMap::new(),log:GuardLog::default(),entry:0 })),Arc::default())
    }
    pub fn current() -> Option<Self> { CURRENT.try_with(Clone::clone).ok() }
    pub async fn scope<F: std::future::Future>(&self, future: F) -> F::Output { CURRENT.scope(self.clone(),future).await }
    pub fn freeze(&self, entry: usize, calls: &[ToolCall], owners: &std::collections::BTreeMap<String,String>) -> Result<()> {
        self.freeze_policies(entry,calls,owners,&std::collections::BTreeMap::new())
    }
    pub fn freeze_policies(&self, entry: usize, calls: &[ToolCall], owners: &std::collections::BTreeMap<String,String>, policies: &std::collections::BTreeMap<(String,String),ToolPolicy>) -> Result<()> {
        let args: Vec<_> = calls.iter().map(|call| serde_json::from_str(&call.arguments).unwrap_or(Value::Null)).collect();
        let candidates: Vec<_> = calls.iter().zip(&args).map(|(call,args)| {
            let owner = owners.get(&call.name).map(String::as_str).unwrap_or("unavailable");
            (owner,call.name.as_str(),args,policies.get(&(owner.to_owned(),call.name.clone())).copied().unwrap_or_else(||policy(&call.name,args,owner)))
        }).collect();
        let mut state = self.0.lock().expect("tool guard poisoned");
        let admissions = state.guard.admit_batch(&candidates)?;
        state.entry = entry;
        state.reply = calls.iter().zip(admissions).map(|(call,a)|(call.id.clone(),a)).collect();
        Ok(())
    }
    pub fn claim(&self, call: &ToolCall) -> Option<Admission> { self.0.lock().expect("tool guard poisoned").reply.remove(&call.id) }
    pub fn claim_available(&self, call: &ToolCall, available: bool, events: &impl GuardEventSink) -> (Option<Admission>,Option<String>) {
        match self.claim(call) {
            Some(Admission::Refuse(receipt)) if available => (None,Some(self.refuse(receipt,call,None,events).to_string())),
            admission => (admission,None),
        }
    }
    pub fn nested(&self, owner: &str, name: &str, args: &Value) -> Result<Admission> {
        Ok(self.0.lock().expect("tool guard poisoned").guard.admit_batch(&[(owner,name,args,policy(name,args,owner))])?.pop().expect("one leaf"))
    }
    pub fn observe(&self, admission: Option<Admission>, kind: OutcomeKind, value: &Value, call: &ToolCall, parent: Option<(&str,u32)>, events: &impl GuardEventSink) -> Vec<GuardReceipt> {
        let Some(Admission::Permit(permit)) = admission else { return Vec::new(); };
        let mut state = self.0.lock().expect("tool guard poisoned");
        let notices = state.guard.observe(permit,kind,value);
        notices.into_iter().map(|notice| record(&mut state,notice,call,parent,events)).collect()
    }
    pub fn refuse(&self, receipt: GuardReceipt, call: &ToolCall, parent: Option<(&str,u32)>, events: &impl GuardEventSink) -> Value {
        let mut state = self.0.lock().expect("tool guard poisoned");
        record(&mut state,receipt,call,parent,events).refusal()
    }
    pub fn log(&self) -> GuardLog { self.0.lock().expect("tool guard poisoned").log.clone() }
    pub fn notices(&self, call: &ToolCall) -> Vec<GuardReceipt> {
        let state = self.0.lock().expect("tool guard poisoned");
        state.log.guard_receipts.iter().filter(|notice| notice.entry_index == state.entry
            && (notice.tool_call_id.as_deref() == Some(call.id.as_str())
                || notice.parent_tool_call_id.as_deref() == Some(call.id.as_str()))).cloned().collect()
    }
    pub fn observe_journal(&self, events: &impl GuardEventSink) {
        let observations: Vec<_> = {
            let mut journal = self.1.lock().expect("tool journal poisoned");
            journal.slots.iter_mut().filter_map(|slot| {
                let crate::tool_journal::Phase::Completed(_,value) = &slot.phase else { return None; };
                if slot.observed { return None; }
                slot.observed = true;
                Some((slot.call.clone(),slot.admission.take(),slot.kind,value.clone()))
            }).collect()
        };
        for (call,admission,kind,value) in observations { self.observe(admission,kind,&value,&call,None,events); }
    }
    pub fn settle_journal(&self, turn: &mut crate::Turn, events: &impl GuardEventSink) {
        // Cancellation owns all remaining slots together. Observe native model
        // order, including unconfirmed earlier work, before any later completion.
        let pending: Vec<_> = {
            let mut journal = self.1.lock().expect("tool journal poisoned");
            journal.slots.iter_mut().filter_map(|slot| {
                if slot.observed { return None; }
                let (kind,value) = match &slot.phase {
                    crate::tool_journal::Phase::Dispatched => (OutcomeKind::UnknownEffect,Value::Null),
                    crate::tool_journal::Phase::NotStarted => (OutcomeKind::NotRun,Value::Null),
                    crate::tool_journal::Phase::Completed(_,value) => (slot.kind,value.clone()),
                };
                slot.observed = true;
                Some((slot.call.clone(),slot.admission.take(),kind,value))
            }).collect()
        };
        for (call,admission,kind,value) in pending { self.observe(admission,kind,&value,&call,None,events); }
        let entry_index = self.0.lock().expect("tool guard poisoned").entry;
        let mut journal = self.1.lock().expect("tool journal poisoned");
        for slot in journal.slots.drain(..).filter(|slot| !slot.acknowledged) {
            if turn.entries.iter().skip(entry_index.saturating_add(1))
                .take_while(|entry| !matches!(entry,crate::Entry::Assistant { .. }))
                .any(|entry|matches!(entry,crate::Entry::Tool { id,.. } if id == &slot.call.id)) { continue; }
            let (approved,value) = match slot.phase {
                crate::tool_journal::Phase::Completed(approved,value) => (approved,value),
                crate::tool_journal::Phase::Dispatched => (false,serde_json::json!({"status":"unknown","code":"tool_effect_unconfirmed","message":"The request was dispatched but its outcome is unconfirmed. Do not replay it."})),
                crate::tool_journal::Phase::NotStarted => (false,serde_json::json!({"status":"not_run","message":"The turn stopped before dispatch."})),
            };
            let mut result = value.to_string();
            if result.len() > 98_304 { result.truncate(result.floor_char_boundary(98_000)); result.push_str(" [result clipped after interruption]"); }
            turn.entries.push(crate::Entry::Tool { id:slot.call.id,name:slot.call.name,approved,result,content:None });
        }
    }
}

fn record(state: &mut State, mut notice: GuardReceipt, call: &ToolCall, parent: Option<(&str,u32)>, events: &impl GuardEventSink) -> GuardReceipt {
    notice.entry_index = state.entry;
    if let Some((parent,ordinal)) = parent {
        notice.parent_tool_call_id = Some(parent.to_owned()); notice.helper_ordinal = Some(ordinal);
    } else { notice.tool_call_id = Some(call.id.clone()); }
    state.log.record(notice.clone());
    events.publish_guard(notice.clone());
    notice
}

pub(crate) fn policy(name: &str, args: &Value, owner: &str) -> ToolPolicy {
    if name.ends_with("_get_result") || name.ends_with("_poll") { return ToolPolicy::Poll; }
    match name {
        "process_manage" if matches!(args["action"].as_str(),Some("wait" | "list" | "poll" | "log")) => ToolPolicy::Poll,
        "execute_code" => ToolPolicy::Container,
        "terminal" | "get_current_time" | "clarify" => ToolPolicy::Diagnostic,
        "read_file" | "list_directory" | "search_files" | "web_search" | "web_extract" | "skills_list" | "skill_view" | "tool_search" | "tool_describe" | "code_output_read" => ToolPolicy::Read,
        "write_file" | "patch" => ToolPolicy::Mutation,
        _ if owner.contains("browser") || owner.contains("computer") || name.contains("browser") || name.contains("computer") => ToolPolicy::Diagnostic,
        _ => ToolPolicy::Effect,
    }
}

/// Preserve native object keys. Scalar/array helper values retain their exact return type;
/// their notices still travel through the owning Event/GuardLog channel.
pub(crate) fn annotate(mut value: Value, notices: Vec<GuardReceipt>) -> Value {
    if !notices.is_empty() && let Some(object) = value.as_object_mut() {
        object.entry("_mercury_guard").or_insert_with(|| serde_json::json!(notices));
    }
    value
}

pub(crate) fn validation(kind: &mut OutcomeKind, error: impl std::fmt::Display) -> (bool,Value) {
    *kind = OutcomeKind::ValidationFailure;
    (false,serde_json::json!({"error":error.to_string()}))
}

pub(crate) fn resolve(kind: OutcomeKind, approved: bool) -> OutcomeKind {
    if kind == OutcomeKind::NotRun { disposition(approved) } else { kind }
}

pub(crate) fn disposition(approved: bool) -> OutcomeKind {
    if approved { OutcomeKind::Executed } else { OutcomeKind::NotRun }
}
