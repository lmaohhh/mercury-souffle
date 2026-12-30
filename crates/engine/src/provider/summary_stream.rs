//! Summary SSE has its own progress clock. Reuse the native turn decoders for
//! sequencing and finality, but never retain a continuation or expose tool calls.
use super::*;
use crate::{usage::Usage,loop_guard::output::is_loop};
use tokio::time::Instant;

const SUMMARY_BYTES: usize = 256 * 1024;
const FIRST: Duration = Duration::from_secs(1800);
const IDLE: Duration = Duration::from_secs(2210);
const TOTAL: Duration = Duration::from_secs(7200);

struct Deadlines {
    next: Instant,
    ceiling: Instant,
}

impl Deadlines {
    fn new(start: Instant) -> Self {
        Self { next: start + FIRST, ceiling: start + TOTAL }
    }

    fn progress(&mut self, now: Instant) {
        self.next = self.ceiling.min(now + IDLE);
    }

    async fn wait<T>(&self, operation: impl Future<Output = T>) -> Result<T> {
        // timeout_at polls the future first, including an already-ready send or
        // an endless supply of buffered events. Don't let either bypass the clock.
        ensure!(Instant::now() < self.next, "Summary deadline expired");
        let result = tokio::time::timeout_at(self.next, operation).await.context("Summary timed out")?;
        ensure!(Instant::now() < self.next, "Summary deadline expired");
        Ok(result)
    }
}

pub(super) async fn run(
    provider: &Provider,
    request: RequestBuilder,
    authenticated: bool,
    cap: Option<u64>,
    start: Instant,
) -> Result<(String, ProviderOutput)> {
    let mut clock = Deadlines::new(start);
    let send = Provider::send_request(request, authenticated, provider.config.kind);
    let response = clock.wait(send).await??;
    let mut pass = Pass::default();
    // Summary bytes are not a conversation entry; never trim an unrelated raw row.
    pass.guard.bind(usize::MAX,0);
    pass.guard.begin()?;
    let wire = provider.protocol;
    let field = provider.options.reasoning_field.as_deref().unwrap_or_default();
    let result = pass.receive(response, wire, reasoning_carrier_field(field), &mut clock).await;
    pass.guard.finish(result.is_err())?;
    if let Err(error) = result {
        if is_loop(&error) { return Err(error); }
        if pass.output.usage.is_none() {
            return Err(error);
        }
        pass.output.maintenance_error = Some(provider.summary_failure(error));
    }
    Ok(pass.finish(wire, cap))
}

struct Pass {
    guard: OutputSlot,
    text: String,
    output: ProviderOutput,
    metered: bool,
    chat: OpenAiStream,
    messages: AnthropicStream,
    responses: ResponsesStream,
}

impl Default for Pass {
    fn default() -> Self {
        let guard = OutputSlot::default();
        Self {
            guard:guard.clone(), text:String::new(), output:ProviderOutput::default(), metered:false,
            chat:OpenAiStream { guard:guard.clone(),..Default::default() },
            messages:AnthropicStream { guard:guard.clone(),..Default::default() },
            responses:ResponsesStream { guard,..Default::default() },
        }
    }
}

impl Pass {
    async fn receive(
        &mut self,
        response: Response,
        wire: Protocol,
        field: &str,
        clock: &mut Deadlines,
    ) -> Result<()> {
        self.chat.reasoning_field = field.to_owned();
        let content_type = response.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("");
        let media = content_type.split(';').next().unwrap_or_default().trim();
        ensure!(media.is_empty() || media.eq_ignore_ascii_case("text/event-stream")
            || media.eq_ignore_ascii_case("application/octet-stream"), "Expected a summary event stream");
        let mut size = 0usize;
        let bytes = response.bytes_stream().map(move |chunk| -> Result<_> {
            let chunk = chunk.map_err(|_| anyhow!("Summary stream interrupted"))?;
            size = size.saturating_add(chunk.len());
            ensure!(size <= MAX_STREAM_BYTES, "Summary stream exceeded the maximum size");
            Ok(chunk)
        });
        let mut events = Box::pin(sse_input::events(bytes));
        while let Some(event) = clock.wait(events.next()).await? {
            let event = event.map_err(|_| anyhow!("Invalid or interrupted summary event stream"))?;
            let data = event.data.trim();
            if data.is_empty() {
                continue;
            }
            if data == "[DONE]" {
                self.output.final_event = wire == Protocol::OpenAi && event.event != "error";
                break;
            }
            let value: Value = serde_json::from_str(data).context("Invalid summary event")?;
            self.account(wire, &value);
            self.guard.usage(self.output.usage);
            if event.event == "error" || value["type"] == "error" || !value["error"].is_null() {
                return Err(provider_error(&value));
            }
            let done = self.observe(wire, &value);
            if self.output.maintenance_error.is_none() {
                match self.decode(wire, data) {
                    Ok(progress) if progress || reasoning_progress(wire, &value, field) => {
                        clock.progress(Instant::now());
                    }
                    Ok(_) => {}
                    Err(error) if is_loop(&error) => return Err(error),
                    Err(_) => self.discard(),
                }
            }
            if done {
                break;
            }
        }
        Ok(())
    }

    // Usage may be a trailer after a discarded delta, or live *on* the
    // incomplete/failed event that the normal turn decoder rejects.
    fn account(&mut self, wire: Protocol, event: &Value) {
        match wire {
            Protocol::OpenAi => {
                let usage = &event["usage"];
                if let Some(counts) = Usage::chat(usage) {
                    self.output.usage = Some(counts);
                    self.metered = usage["completion_tokens"].is_u64();
                }
            }
            Protocol::Responses => {
                let usage = event.pointer("/response/usage").filter(|value| value.is_object())
                    .unwrap_or(&event["usage"]);
                // An in-progress estimate is not a final cost receipt.
                self.metered = false;
                if let Some(counts) = Usage::responses(usage) {
                    self.output.usage = Some(counts);
                    self.metered = usage["output_tokens"].is_u64();
                }
            }
            Protocol::Anthropic => {
                let start = &event["message"]["usage"];
                let delta = &event["usage"];
                if start["input_tokens"].is_u64() {
                    self.output.usage.get_or_insert_default().update_anthropic(start);
                    self.metered = false;
                }
                if delta.is_object() {
                    self.metered |= self.output.usage.is_some() && delta["output_tokens"].is_u64();
                    self.output.usage.get_or_insert_default().update_anthropic(delta);
                }
            }
        }
    }

    fn observe(&mut self, wire: Protocol, event: &Value) -> bool {
        let kind = event["type"].as_str().unwrap_or_default();
        match wire {
            Protocol::OpenAi => {
                for choice in event["choices"].as_array().into_iter().flatten() {
                    self.output.truncated |= choice["finish_reason"] == "length";
                    let delta = &choice["delta"];
                    if nonempty(&delta["refusal"]) || !delta["function_call"].is_null()
                        || delta["tool_calls"].as_array().is_some_and(|calls| !calls.is_empty())
                    {
                        self.discard();
                    }
                }
            }
            Protocol::Anthropic => {
                let reason = &event["delta"]["stop_reason"];
                self.output.truncated |= reason == "max_tokens" || reason == "model_context_window_exceeded";
                if reason == "refusal" || event["content_block"]["type"] == "tool_use" {
                    self.discard();
                }
                self.output.final_event = kind == "message_stop";
            }
            Protocol::Responses => return self.observe_response(kind, event),
        }
        self.output.final_event
    }

    fn observe_response(&mut self, kind: &str, event: &Value) -> bool {
        if kind.starts_with("response.refusal") || kind.starts_with("response.function_call_arguments")
            || event.get("item").is_some_and(|item| rejected_item(item, kind == "response.output_item.done"))
            || completed_output(event).is_some_and(|items| items.iter().any(|item| rejected_item(item, true)))
        {
            self.discard();
        }
        let finished = matches!(kind, "response.completed" | "response.done");
        let envelopes = [event, &event["response"]];
        self.output.truncated |= kind == "response.incomplete" || envelopes.iter().any(|value| {
            value["status"] == "incomplete" || !value["incomplete_details"].is_null()
        });
        if self.output.truncated || matches!(kind, "response.failed" | "response.error" | "response.cancelled")
            || !event["response"]["error"].is_null()
            || (finished && envelopes.iter().any(|value| invalid_status(value)))
        {
            self.discard();
            return true;
        }
        self.output.final_event = finished;
        finished
    }

    fn decode(&mut self, wire: Protocol, data: &str) -> Result<bool> {
        let mut progress = false;
        let mut emit = |part: &str| -> Result<()> {
            self.guard.push(OutputChannel::Visible,part)?;
            ensure!(part.len() <= SUMMARY_BYTES - self.text.len(), "Oversized summary");
            self.text.push_str(part);
            progress |= !part.trim().is_empty();
            Ok(())
        };
        match wire {
            Protocol::OpenAi => {
                self.chat.accept(data, &mut emit)?;
                // Only a liveness signal here; never build a hidden continuation.
                self.chat.reasoning_content = None;
            }
            Protocol::Anthropic => { self.messages.accept(data, &mut emit)?; }
            Protocol::Responses => { self.responses.accept(data, &mut emit)?; }
        }
        Ok(progress)
    }

    fn discard(&mut self) {
        self.text.clear();
        self.output.maintenance_error = Some(anyhow!("Unusable summary response"));
    }

    fn finish(mut self, wire: Protocol, cap: Option<u64>) -> (String, ProviderOutput) {
        let result = match wire {
            Protocol::OpenAi => self.chat.finish(),
            Protocol::Anthropic => self.messages.finish(),
            Protocol::Responses => self.responses.finish(),
        };
        let within_budget = cap.is_none_or(|limit| {
            self.metered && self.output.usage.is_some_and(|usage| usage.output <= limit)
        });
        if !self.output.final_event || self.output.truncated || self.text.trim().is_empty()
            || !result.is_ok_and(|calls| calls.is_empty()) || !within_budget
            || self.output.maintenance_error.is_some()
        {
            self.text.clear();
            self.output.maintenance_error.get_or_insert_with(|| anyhow!("Incomplete or invalid summary"));
        }
        (self.text, self.output)
    }
}

fn invalid_status(value: &Value) -> bool {
    !value["status"].is_null() && value["status"] != "completed"
}

fn rejected_item(item: &Value, done: bool) -> bool {
    match item["type"].as_str() {
        Some("reasoning") => false,
        Some("message") => (done && invalid_status(item))
            || item["content"].as_array().is_some_and(|parts| parts.iter().any(|part| part["type"] == "refusal")),
        _ => true,
    }
}

fn nonempty(value: &Value) -> bool {
    value.as_str().is_some_and(|text| !text.trim().is_empty())
}

fn reasoning_progress(wire: Protocol, event: &Value, field: &str) -> bool {
    let kind = event["type"].as_str().unwrap_or_default();
    let delta = &event["delta"];
    match wire {
        Protocol::OpenAi => event["choices"].as_array().into_iter().flatten().any(|choice| {
            let delta = &choice["delta"];
            choice["index"] == 0 && [field, "reasoning_content", "reasoning"].iter().any(|key| nonempty(&delta[*key]))
        }),
        Protocol::Anthropic => kind == "content_block_delta" && nonempty(&delta["thinking"]),
        Protocol::Responses => kind.starts_with("response.reasoning") && kind.ends_with(".delta") && nonempty(delta),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_generated_answer_or_reasoning_can_extend_the_first_and_idle_deadlines() {
        let start = Instant::now();
        let at = |secs| start + Duration::from_secs(secs);
        let mut clock = Deadlines::new(start);
        assert_eq!(clock.next, at(1800));
        for ping in [json!({"type":"response.created"}), json!({"type":"response.in_progress"}), json!({"type":"ping"})] {
            assert!(!reasoning_progress(Protocol::Responses, &ping, ""));
        }
        let role = json!({"choices":[{"index":0,"delta":{"role":"assistant","content":""}}]});
        assert!(!reasoning_progress(Protocol::OpenAi, &role, "reasoning_content"));
        let thinking = json!({"type":"content_block_delta","delta":{"type":"thinking_delta","thinking":"work"}});
        assert!(reasoning_progress(Protocol::Anthropic, &thinking, ""));
        let chat = json!({"choices":[{"index":0,"delta":{"reasoning_content":"work"}}]});
        assert!(reasoning_progress(Protocol::OpenAi, &chat, "reasoning_content"));
        let summary = json!({"type":"response.reasoning_summary_text.delta","delta":"work"});
        assert!(reasoning_progress(Protocol::Responses, &summary, ""));
        clock.progress(at(1700));
        assert_eq!(clock.next, at(3910));
        clock.progress(at(3200));
        assert_eq!(clock.next, at(5410));
        clock.progress(at(5200));
        assert_eq!(clock.next, at(7200));
    }

    #[tokio::test]
    async fn an_already_expired_deadline_never_polls_even_a_ready_dispatch() {
        let mut clock = Deadlines::new(Instant::now());
        clock.next = Instant::now();
        assert!(clock.wait(async { panic!("polled after the deadline") }).await.is_err());
    }
}
