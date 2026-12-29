use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GuardAction { Warn, RefuseAction, StopOutput }

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GuardCode {
    ExactFailure, UnchangedRead, RepeatedEffect, ConsecutiveResult, ShortCycle,
    DistinctFailures, OutputRepetition, WorkCapacity, FingerprintUnavailable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutputChannel { Visible, Reasoning, ReasoningDetails }

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuardReceipt {
    pub code: GuardCode,
    pub action: GuardAction,
    pub entry_index: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_tool_call_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub helper_ordinal: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<OutputChannel>,
    pub observed: u32,
    pub threshold: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replay_keep_bytes: Option<usize>,
    pub message: String,
}

pub const OUTPUT_NOTICE: &str = "Repetitive model output was stopped. Useful partial output is retained; no automatic retry was made.";

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuardLog {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub guard_receipts: Vec<GuardReceipt>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub guard_receipts_truncated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guard_output: Option<GuardReceipt>,
}
impl GuardLog {
    pub fn record(&mut self, receipt: GuardReceipt) {
        if receipt.action == GuardAction::StopOutput {
            self.guard_output = Some(receipt);
        } else if self.guard_receipts.len() < 128 {
            self.guard_receipts.push(receipt);
        } else { self.guard_receipts_truncated = true; }
    }
}


impl GuardReceipt {
    pub(crate) fn new(code: GuardCode, action: GuardAction, observed: u32, threshold: u32) -> Self {
        let message = match action {
            GuardAction::StopOutput => OUTPUT_NOTICE,
            GuardAction::RefuseAction => "This repeated tool action was not run. Use a different approach or provide new evidence.",
            GuardAction::Warn => "Repeated tool activity detected. Check the existing result and change approach if it is not making progress.",
        };
        Self { code, action, entry_index: 0, tool_call_id: None, parent_tool_call_id: None,
            helper_ordinal: None, channel: None, observed, threshold, replay_keep_bytes: None, message: message.into() }
    }

    pub(crate) fn refusal(&self) -> serde_json::Value {
        serde_json::json!({"status":"refused","code":"tool_loop_refused","guardrail_refusal":true,
            "retryable":false,"message":self.message,"guard":self})
    }
}
