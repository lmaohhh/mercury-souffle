use super::*;
use crate::loop_guard::output::OutputLoop;
use crate::loop_guard_test_support::data::events;

// Report a bill before any guard-positive carrier. This distinguishes a typed
// stop from summary_stream's ordinary metered maintenance-error conversion.
fn metered_summary(wire: Wire, text: &str, reasoning: bool, final_only: bool) -> String {
    let visible = if reasoning { "brief" } else { text };
    match wire {
        Wire::Chat => {
            let delta = if reasoning { json!({"reasoning_content":text}) } else { json!({"content":text}) };
            let mut frames = vec![json!({"choices":[],"usage":{"prompt_tokens":51,"completion_tokens":7}})];
            frames.push(json!({"choices":[{"index":0,"delta":delta,"finish_reason":null}]}));
            if reasoning { frames.push(json!({"choices":[{"index":0,"delta":{"content":visible},"finish_reason":null}]})); }
            frames.push(json!({"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}));
            events(frames) + "data: [DONE]\n\n"
        }
        Wire::Messages => {
            let block = if reasoning { json!({"type":"thinking","thinking":if final_only {text} else {""}}) } else { json!({"type":"text","text":if final_only {text} else {""}}) };
            let delta = if reasoning { json!({"type":"thinking_delta","thinking":text}) } else { json!({"type":"text_delta","text":text}) };
            let mut frames = vec![json!({"type":"message_start","message":{"role":"assistant","usage":{"input_tokens":51,"output_tokens":7}}}),json!({"type":"content_block_start","index":0,"content_block":block})];
            if !final_only { frames.push(json!({"type":"content_block_delta","index":0,"delta":delta})); }
            frames.push(json!({"type":"content_block_stop","index":0}));
            if reasoning {
                frames.push(json!({"type":"content_block_start","index":1,"content_block":{"type":"text","text":visible}}));
                frames.push(json!({"type":"content_block_stop","index":1}));
            }
            frames.extend([json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":7}}),json!({"type":"message_stop"})]);
            events(frames)
        }
        Wire::Responses => {
            let item = if reasoning { json!({"type":"reasoning","summary":[{"type":"summary_text","text":text}],"encrypted_content":"opaque"}) } else { json!({"type":"message","role":"assistant","content":[{"type":"output_text","text":text}]}) };
            let mut frames = vec![json!({"type":"response.created","response":{"usage":{"input_tokens":51,"output_tokens":7}}})];
            if !final_only { frames.push(json!({"type":if reasoning {"response.reasoning_summary_text.delta"} else {"response.output_text.delta"},"output_index":0,"content_index":0,"summary_index":0,"delta":text})); }
            let mut output = vec![item];
            if reasoning { output.push(json!({"type":"message","role":"assistant","content":[{"type":"output_text","text":visible}]})); }
            frames.push(json!({"type":"response.completed","response":{"status":"completed","output":output,"usage":{"input_tokens":51,"output_tokens":7}}}));
            events(frames)
        }
    }
}

#[tokio::test]
async fn foreground_summary_watches_the_configured_chat_reasoning_carrier() {
    let frames=vec![Frame::sse(metered_summary(Wire::Chat,&loops(),true,false).replace("reasoning_content","reasoning_text")),
        Frame::sse(metered_summary(Wire::Chat,&prose(800),true,false).replace("reasoning_content","reasoning_text"))];
    let script=Script::new(frames);let peer=Peer::start(script.clone()).await;
    let base=configured(&peer,Wire::Chat);
    let provider=Provider::new_with_options(base.config().clone(),crate::models::GenerationOptions{reasoning_field:Some("reasoning_text".into()),..Default::default()}).unwrap();
    let messages=vec![json!({"role":"user","content":"summary carrier fixture"})];
    let error=provider.summarize_on_route(&messages,None).await.err().expect("custom readable summary reasoning must stop");
    let stopped=error.downcast_ref::<OutputLoop>().unwrap();
    assert_eq!(stopped.receipt.output_channel,Some(crate::loop_guard::receipt::OutputChannel::Reasoning));
    assert_eq!(stopped.usage,Some(crate::usage::Usage{input:51,output:7,cache_read:0,cache_write:0}));
    assert!(!crate::provider::can_fallback(&error));assert_eq!(script.sends(),1);
    let (text,output)=provider.summarize_on_route(&messages,None).await.unwrap();
    assert_eq!(text,"brief");assert!(output.final_event);assert!(output.maintenance_error.is_none());assert_eq!(script.sends(),2);
}

fn healthy_summary(result: (String, ProviderOutput), expected: &str) {
    let (text, output) = result;
    assert_eq!(text, expected);
    assert!(output.final_event && !output.truncated);
    assert!(output.maintenance_error.is_none());
    assert!(output.calls.is_empty());
    let usage = output.usage.unwrap();
    assert_eq!((usage.prompt(), usage.output), (51, 7));
}

async fn summary_case(wire: Wire, reasoning: bool, final_only: bool) {
    let healthy = prose(400);
    let expected = if reasoning { "brief" } else { &healthy };
    let script = Script::new(vec![
        Frame::sse(metered_summary(wire, &healthy, reasoning, final_only)),
        Frame::sse(metered_summary(wire, &loops(), reasoning, final_only)),
        Frame::sse(metered_summary(wire, &healthy, reasoning, final_only)),
    ]);
    let peer = Peer::start(script.clone()).await;
    let provider = configured(&peer, wire);
    healthy_summary(provider.summarize_on_route(&user_messages(), None).await.unwrap(), expected);
    assert_eq!(script.sends(), 1);
    let error = provider.summarize_on_route(&user_messages(), None).await.err().expect("repetitive summary must not be returned as success");
    let stopped = error.downcast_ref::<OutputLoop>().expect("foreground summary must preserve typed OutputLoop, not maintenance success or ProviderFailure");
    let channel = match (wire, reasoning) {
        (_, false) => crate::loop_guard::OutputChannel::Visible,
        (Wire::Responses, true) => crate::loop_guard::OutputChannel::ReasoningDetails,
        (_, true) => crate::loop_guard::OutputChannel::Reasoning,
    };
    assert_eq!(stopped.receipt.channel, Some(channel));
    let usage = stopped.usage.expect("already reported summary usage survives typed stop");
    assert_eq!((usage.prompt(), usage.output), (51, 7));
    assert!(!can_fallback(&error));
    assert_eq!(script.sends(), 2, "summary stop must not replay or recover");
    healthy_summary(provider.summarize_on_route(&user_messages(), None).await.unwrap(), expected);
    assert_eq!(script.sends(), 3, "next explicit summary owns a fresh attempt");
    for sent in script.requests.lock().unwrap().iter() {
        assert_eq!(sent["path"], wire.path());
        assert_eq!(sent["body"]["stream"], true);
        for field in ["tools", "tool_choice", "previous_response_id", "include"] { assert!(sent["body"].get(field).is_none()); }
    }
}

#[tokio::test]
async fn foreground_summary_visible_and_readable_reasoning_stop_typed_on_every_wire() {
    for wire in Wire::ALL {
        for reasoning in [false, true] {
            for final_only in [false, true] { summary_case(wire, reasoning, final_only).await; }
        }
    }
}
