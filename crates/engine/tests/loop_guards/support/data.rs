use serde_json::{Value,json};
#[derive(Clone,Copy,Debug)]
pub enum Wire { Chat, Messages, Responses }
impl Wire {
    pub const ALL: [Self;3] = [Self::Chat,Self::Messages,Self::Responses];
    pub fn name(self) -> &'static str { match self { Self::Chat=>"chat-completions",Self::Messages=>"messages",Self::Responses=>"responses" } }
    pub fn path(self) -> &'static str { match self { Self::Chat=>"/v1/chat/completions",Self::Messages=>"/v1/messages",Self::Responses=>"/v1/responses" } }
}
pub fn loops() -> String { "I will re-check the same unchanged fixture result.\n".repeat(400) }
pub fn prose(n: usize) -> String { (0..n).map(|i|format!("Section {i:05}: atlas route {i:05} visits distinct node {i:05}.\n")).collect() }
pub fn events(values: Vec<Value>) -> String { values.into_iter().map(|v|format!("data: {v}\n\n")).collect() }
pub fn reply(wire: Wire,text: &str,reasoning: bool,final_only: bool) -> String {
    match wire {
        Wire::Chat => {
            let delta = if reasoning { json!({"reasoning_content":text}) } else { json!({"content":text}) };
            events(vec![json!({"choices":[{"index":0,"delta":delta,"finish_reason":null}]}),json!({"choices":[{"index":0,"delta":{"content":"Done"},"finish_reason":"stop"}]})])+"data: [DONE]\n\n"
        }
        Wire::Messages => {
            let block = if reasoning { json!({"type":"thinking","thinking":if final_only {text} else {""}}) } else { json!({"type":"text","text":if final_only {text} else {""}}) };
            let delta = if reasoning { json!({"type":"thinking_delta","thinking":text}) } else { json!({"type":"text_delta","text":text}) };
            let mut v=vec![json!({"type":"message_start","message":{"role":"assistant","usage":{"input_tokens":1,"output_tokens":0}}}),json!({"type":"content_block_start","index":0,"content_block":block})];
            if !final_only { v.push(json!({"type":"content_block_delta","index":0,"delta":delta})); }
            v.extend([json!({"type":"content_block_stop","index":0}),json!({"type":"content_block_start","index":1,"content_block":{"type":"text","text":"Done"}}),json!({"type":"content_block_stop","index":1}),json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":1}}),json!({"type":"message_stop"})]); events(v)
        }
        Wire::Responses => {
            let item=if reasoning {json!({"type":"reasoning","summary":[{"type":"summary_text","text":text}],"encrypted_content":"opaque"})} else {json!({"type":"message","role":"assistant","content":[{"type":"output_text","text":text}]})};
            let mut v=vec![];
            if !final_only { v.push(json!({"type":if reasoning {"response.reasoning_summary_text.delta"} else {"response.output_text.delta"},"output_index":0,"content_index":0,"summary_index":0,"delta":text})); }
            let mut output=vec![item];
            if reasoning { output.push(json!({"type":"message","role":"assistant","content":[{"type":"output_text","text":"Done"}]})); }
            v.push(json!({"type":"response.completed","response":{"output":output,"usage":{"input_tokens":1,"output_tokens":1}}}));events(v)
        }
    }
}
pub fn tool_reply(wire: Wire,calls: &[(&str,&str,Value)]) -> String {
    match wire {
        Wire::Chat => {
            let calls:Vec<_>=calls.iter().enumerate().map(|(i,(id,name,args))|json!({"index":i,"id":id,"type":"function","function":{"name":name,"arguments":args.to_string()}})).collect();
            events(vec![json!({"choices":[{"index":0,"delta":{"tool_calls":calls},"finish_reason":"tool_calls"}]})])+"data: [DONE]\n\n"
        }
        Wire::Messages => {
            let mut v=vec![json!({"type":"message_start","message":{"role":"assistant"}})];
            for (i,(id,name,args)) in calls.iter().enumerate() { v.push(json!({"type":"content_block_start","index":i,"content_block":{"type":"tool_use","id":id,"name":name,"input":args}}));v.push(json!({"type":"content_block_stop","index":i})); }
            v.extend([json!({"type":"message_delta","delta":{"stop_reason":"tool_use"}}),json!({"type":"message_stop"})]);events(v)
        }
        Wire::Responses => {
            let output:Vec<_>=calls.iter().map(|(id,name,args)|json!({"type":"function_call","call_id":id,"name":name,"arguments":args.to_string()})).collect();
            events(vec![json!({"type":"response.completed","response":{"output":output}})])
        }
    }
}
pub fn json_reply(wire: Wire,text: &str,call: Option<(&str,&str,Value)>) -> Value {
    match wire {
        Wire::Chat => {
            let message=match call {Some((id,name,args))=>json!({"role":"assistant","content":null,"tool_calls":[{"id":id,"type":"function","function":{"name":name,"arguments":args.to_string()}}]}),None=>json!({"role":"assistant","content":text})};
            json!({"choices":[{"message":message,"finish_reason":if message["tool_calls"].is_array() {"tool_calls"} else {"stop"}}]})
        }
        Wire::Messages => match call {
            Some((id,name,args))=>json!({"role":"assistant","content":[{"type":"tool_use","id":id,"name":name,"input":args}],"stop_reason":"tool_use"}),
            None=>json!({"role":"assistant","content":[{"type":"text","text":text}],"stop_reason":"end_turn"}),
        },
        Wire::Responses => unreachable!("Responses always streams"),
    }
}
