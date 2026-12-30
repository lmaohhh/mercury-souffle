//! Exact digest evidence, frozen-reply admission and ordered leaf observations.
use super::{fingerprint::{self as fp, Digest}, GuardAction, GuardCode, GuardReceipt};
use serde_json::Value;
use std::collections::{HashMap, VecDeque};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ToolPolicy { Read, Poll, Mutation, Effect, Diagnostic, Container }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OutcomeKind { Executed, ValidationFailure, NotRun, GuardRefusal, UnknownEffect }

pub(crate) struct Permit { signature: Digest, tool: Digest, policy: ToolPolicy, container: bool, credit: Option<u64> }
pub(crate) enum Admission { Permit(Permit), Refuse(GuardReceipt) }
#[derive(Default)]
struct Record {
    failures: u32,
    retry_epoch: u64,
    reserved_epoch: Option<u64>,
    read: Option<(Digest, u32, u64)>,
    distinct_scope: Option<(u64, u64)>,
    tool: Digest,
}
#[derive(Clone, Copy, PartialEq, Eq)]
struct Leaf { signature: Digest, result: Digest, poll: bool }
#[derive(Default)]
pub(crate) struct ToolLoopGuard {
    records: HashMap<Digest, Record>,
    allowance: usize,
    epoch: u64,
    tool_failures: HashMap<Digest, (u64, u64, u32)>,
    effect: Option<(Digest, Digest, u32)>,
    consecutive: Option<(Digest, u32)>,
    history: VecDeque<Leaf>,
    unavailable_warned: bool,
}

impl ToolLoopGuard {
    pub fn new(allowance: usize) -> Self { Self { allowance, ..Default::default() } }

    /// Candidate decisions use only the complete previous-reply evidence. Reservations
    /// apply solely to the one progress credit; observations cannot revoke siblings.
    pub fn admit_batch(&mut self, calls: &[(&str, &str, &Value, ToolPolicy)]) -> anyhow::Result<Vec<Admission>> {
        calls.iter().map(|(owner,name,args,policy)| self.admit(owner,name,args,*policy)).collect()
    }

    fn admit(&mut self, owner: &str, name: &str, args: &Value, policy: ToolPolicy) -> anyhow::Result<Admission> {
        let Some(signature) = fp::arguments(owner,name,args) else {
            return Ok(Admission::Refuse(GuardReceipt::new(GuardCode::FingerprintUnavailable,GuardAction::RefuseAction,0,0)));
        };
        let tool = fp::arguments(owner,name,&Value::Null).expect("bounded native identity");
        if !self.records.contains_key(&signature) {
            anyhow::ensure!(self.records.len() < self.allowance,"Tool guard accounting exceeded the admitted native work envelope");
            self.records.insert(signature, Record { tool, retry_epoch:self.epoch, ..Default::default() });
        }
        let record = self.records.get_mut(&signature).expect("admitted signature");
        let credit = (record.failures >= 5 && self.epoch > record.retry_epoch
            && record.reserved_epoch != Some(self.epoch)).then_some(self.epoch);
        let blocked = if record.failures >= 5 && credit.is_none() {
            Some((GuardCode::ExactFailure, record.failures))
        } else if policy == ToolPolicy::Read {
            record.read.filter(|(_,n,epoch)| *n >= 5 && *epoch == self.epoch).map(|(_,n,_)| (GuardCode::UnchangedRead,n))
        } else { None };
        let blocked = blocked.or_else(|| self.effect.filter(|(key,_,n)| key == &signature && *n >= 5)
            .map(|(_,_,n)| (GuardCode::RepeatedEffect,n)));
        if let Some((code,count)) = blocked {
            return Ok(Admission::Refuse(GuardReceipt::new(code,GuardAction::RefuseAction,count,5)));
        }
        if let Some(epoch) = credit { record.reserved_epoch = Some(epoch); }
        Ok(Admission::Permit(Permit { signature, tool, policy, container:policy == ToolPolicy::Container, credit }))
    }

    pub fn observe(&mut self, permit: Permit, kind: OutcomeKind, value: &Value) -> Vec<GuardReceipt> {
        if let Some(epoch) = permit.credit {
            let record = self.records.get_mut(&permit.signature).expect("admitted signature");
            if record.reserved_epoch == Some(epoch) { record.reserved_epoch = None; }
            if !matches!(kind, OutcomeKind::NotRun | OutcomeKind::GuardRefusal) { record.retry_epoch = record.retry_epoch.max(epoch); }
        }
        if matches!(kind, OutcomeKind::NotRun | OutcomeKind::GuardRefusal) { return Vec::new(); }
        if matches!(kind, OutcomeKind::ValidationFailure | OutcomeKind::UnknownEffect) || failed(value) {
            return self.failure(permit);
        }
        let digest = fp::result(if permit.container { "execute_code" } else { "" },value);
        let Some(digest) = digest else {
            self.effect = None; self.consecutive = None; self.history.clear();
            if std::mem::replace(&mut self.unavailable_warned,true) { return Vec::new(); }
            return vec![GuardReceipt::new(GuardCode::FingerprintUnavailable,GuardAction::Warn,0,0)];
        };
        if permit.container { return Vec::new(); } // Empty wrappers never erase authenticated leaf evidence.
        self.success(permit,value,digest)
    }

    fn failure(&mut self, permit: Permit) -> Vec<GuardReceipt> {
        self.effect = None; self.consecutive = None; self.history.clear();
        let record = self.records.get_mut(&permit.signature).expect("admitted signature");
        record.failures = record.failures.saturating_add(1); record.read = None;
        let count = record.failures;
        let tool = self.tool_failures.entry(permit.tool).or_insert((0,self.epoch,0));
        if tool.1 != self.epoch { tool.1 = self.epoch; tool.2 = 0; }
        let scope = (tool.0,self.epoch);
        let newly_distinct = record.distinct_scope != Some(scope);
        record.distinct_scope = Some(scope);
        if newly_distinct { tool.2 = tool.2.saturating_add(1); }
        let distinct = tool.2;
        let mut notices = Vec::new();
        notice(&mut notices,GuardCode::ExactFailure,count,2);
        if permit.policy != ToolPolicy::Diagnostic && newly_distinct {
            notice(&mut notices,GuardCode::DistinctFailures,distinct,3);
        }
        notices
    }

    fn success(&mut self, permit: Permit, value: &Value, digest: Digest) -> Vec<GuardReceipt> {
        let mut notices = Vec::new();
        let record = self.records.get_mut(&permit.signature).expect("admitted signature");
        record.failures = 0;
        if permit.policy == ToolPolicy::Read {
            let count = record.read.filter(|(last,_,epoch)| last == &digest && *epoch == self.epoch).map_or(1,|(_,n,_)|n.saturating_add(1));
            record.read = Some((digest,count,self.epoch));
            notice(&mut notices,GuardCode::UnchangedRead,count,2);
        }
        // Successful outcomes clear this tool's distinct-failure set, not other failed signatures.
        let tool = self.tool_failures.entry(permit.tool).or_default();
        tool.0 = tool.0.saturating_add(1); tool.2 = 0;
        if permit.policy == ToolPolicy::Mutation {
            self.epoch = self.epoch.saturating_add(1);
            // Read and distinct-failure scopes reset lazily in O(1).
        }
        self.observe_effect(&permit,value,&mut notices);
        self.observe_sequence(&permit,digest,&mut notices);
        notices
    }

    fn observe_effect(&mut self, permit: &Permit, value: &Value, notices: &mut Vec<GuardReceipt>) {
        if !matches!(permit.policy, ToolPolicy::Effect | ToolPolicy::Mutation) { self.effect = None; return; }
        let Some(result) = fp::effect(value) else { self.effect = None; return; };
        let count = self.effect.filter(|(key,last,_)| key == &permit.signature && last == &result).map_or(1,|(_,_,n)|n.saturating_add(1));
        self.effect = Some((permit.signature,result,count));
        notice(notices,GuardCode::RepeatedEffect,count,3);
    }

    fn observe_sequence(&mut self, permit: &Permit, result: Digest, notices: &mut Vec<GuardReceipt>) {
        let poll = permit.policy == ToolPolicy::Poll;
        if !poll {
            let count = self.consecutive.filter(|(last,_)| last == &result).map_or(1,|(_,n)|n.saturating_add(1));
            self.consecutive = Some((result,count));
            for threshold in [3,5] { notice(notices,GuardCode::ConsecutiveResult,count,threshold); }
        } else { self.consecutive = None; }
        self.history.push_back(Leaf { signature:permit.signature,result,poll });
        if self.history.len() > 64 { self.history.pop_front(); }
        let history = self.history.make_contiguous();
        for period in 2..=4 {
            for laps in [3,5] {
                if cycle(history,period,laps) {
                    notices.push(GuardReceipt::new(GuardCode::ShortCycle,GuardAction::Warn,laps as u32,laps as u32));
                }
            }
        }
    }
    #[cfg(test)]
    pub fn retained(&self) -> usize { self.records.len() }
    #[cfg(test)]
    pub fn history_len(&self) -> usize { self.history.len() }
}

fn notice(notices: &mut Vec<GuardReceipt>,code: GuardCode,count: u32,threshold: u32) {
    if count == threshold { notices.push(GuardReceipt::new(code,GuardAction::Warn,count,threshold)); }
}

fn cycle(history: &[Leaf], period: usize, laps: usize) -> bool {
    let n = period * laps;
    if history.len() < n { return false; }
    let tail = &history[history.len()-n..];
    if tail.iter().all(|leaf|leaf.poll) || tail[..period].windows(2).all(|w|w[0] == w[1]) { return false; }
    tail.iter().enumerate().all(|(i,leaf)|*leaf == tail[i%period])
        && (history.len() == n || history[history.len()-n-1] != tail[period-1])
}

pub(crate) fn failed(value: &Value) -> bool {
    value.get("error").is_some_and(|e| !e.is_null() && e != "" && e != &Value::Bool(false))
        || value["isError"].as_bool() == Some(true)
        || matches!(value["status"].as_str(),Some("error" | "failed"))
        || value["exit_code"].as_i64().is_some_and(|n|n != 0)
}
