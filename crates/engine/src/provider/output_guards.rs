//! Readable carrier extraction only; signatures, encrypted bytes and tool JSON are never watched.
use super::*;

impl Provider {
    /// A typed output stop keeps its original receipt and physical bill. Native
    /// provider failures retain retry/commit/cooldown evidence; only unclassified
    /// transport/parser failures become ordinary permanent provider failures.
    pub(super) fn request_failure(error: anyhow::Error) -> Result<ProviderFailure> {
        if crate::loop_guard::output::is_loop(&error) { return Err(error); }
        Ok(match error.downcast::<ProviderFailure>() {
            Ok(failure) => failure,
            Err(error) => ProviderFailure::new(FailureKind::Permanent,format!("{error:#}")),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn classification_preserves_typed_stops_and_native_failure_metadata() {
        use crate::loop_guard::{GuardCode,GuardAction,GuardReceipt,output::OutputLoop};
        let receipt=GuardReceipt::new(GuardCode::OutputRepetition,GuardAction::StopOutput,5,5);
        let usage=crate::usage::Usage{input:17,output:5,cache_read:0,cache_write:0};
        let original=OutputLoop{receipt:receipt.clone(),usage:Some(usage)};
        let stopped=Provider::request_failure(anyhow::Error::new(original).context("physical summary stream")).unwrap_err();
        let retained=stopped.downcast_ref::<OutputLoop>().unwrap();
        assert_eq!(retained.receipt,receipt);assert_eq!(retained.usage,Some(usage));
        assert!(format!("{stopped:#}").contains("physical summary stream"));
        let until=Instant::now()+Duration::from_secs(31);
        let native=ProviderFailure{message:"native retry classification".into(),kind:FailureKind::RateLimit,status:Some(reqwest::StatusCode::TOO_MANY_REQUESTS),retry_until:Some(until),cooldown_route:Some([7;32]),committed:true,turn_limit:true};
        let failure=Provider::request_failure(native.into()).unwrap();
        assert_eq!(failure.kind,FailureKind::RateLimit);assert_eq!(failure.status,Some(reqwest::StatusCode::TOO_MANY_REQUESTS));
        assert_eq!(failure.retry_until,Some(until));assert_eq!(failure.cooldown_route,Some([7;32]));
        assert!(failure.committed&&failure.turn_limit);assert_eq!(failure.message,"native retry classification");
        let failure=Provider::request_failure(anyhow!("ordinary parser failure")).unwrap();
        assert_eq!(failure.kind,FailureKind::Permanent);assert!(failure.message.contains("ordinary parser failure"));assert!(!failure.committed);
    }
}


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
