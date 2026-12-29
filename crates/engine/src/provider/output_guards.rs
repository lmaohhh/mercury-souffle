//! Readable carrier extraction only; signatures, encrypted bytes and tool JSON are never watched.
use super::*;

pub(super) fn watch_details(guard: &OutputSlot, details: Option<&Value>) -> Result<()> {
    for part in details.and_then(Value::as_array).into_iter().flatten() {
        let text = match part["type"].as_str() {
            Some("reasoning.text") => part["text"].as_str(),
            Some("reasoning.summary") => part["summary"].as_str(),
            _ => None,
        };
        if let Some(text) = text { guard.push(OutputChannel::ReasoningDetails, text)?; }
    }
    Ok(())
}

impl ResponsesStream {
    pub(super) fn complete_reasoning(&mut self, index: u64, item: &Value) -> Result<()> {
        for (field, summary) in [("summary", true), ("content", false)] {
            for (part, block) in item[field].as_array().into_iter().flatten().enumerate() {
                if !matches!(block["type"].as_str(), Some("summary_text" | "reasoning_text" | "text")) { continue; }
                let text = block["text"].as_str().unwrap_or_default();
                let shown = self.reasoning_shown.entry((index, part, summary)).or_default();
                if *shown < text.len() {
                    let new = text.get(*shown..).context("Inconsistent reasoning text boundary")?;
                    self.guard.push(if summary { OutputChannel::ReasoningDetails } else { OutputChannel::Reasoning }, new)?;
                    *shown = text.len();
                }
            }
        }
        Ok(())
    }
}

pub(super) fn watch_json(reply: &Value, protocol: Protocol, reasoning_field: &str) -> Result<()> {
    let guard = OutputSlot::default();
    match protocol {
        Protocol::OpenAi => {
            let message = &reply["choices"][0]["message"];
            for field in ["content", "refusal"] {
                if let Some(text) = message[field].as_str() { guard.push(OutputChannel::Visible, text)?; }
            }
            if let Some(text) = message[reasoning_carrier_field(reasoning_field)].as_str() { guard.push(OutputChannel::Reasoning, text)?; }
            watch_details(&guard, message.get("reasoning_details"))?;
        }
        Protocol::Anthropic => {
            for block in reply["content"].as_array().into_iter().flatten() {
                match block["type"].as_str() {
                    Some("text") => guard.push(OutputChannel::Visible, block["text"].as_str().unwrap_or_default())?,
                    Some("thinking") => guard.push(OutputChannel::Reasoning, block["thinking"].as_str().unwrap_or_default())?,
                    _ => {}
                }
            }
        }
        Protocol::Responses => {} // Native Responses extraction was already watched while streaming.
    }
    guard.finish(false)?;
    Ok(())
}
