use super::*;
use crate::inference::{CompletionInference, InferenceTarget, StructuredTool};

const WARNING: &str = "Repeated tool activity detected. Check the existing result and change approach if it is not making progress.";

fn native_results(wire: Wire, request: &Value) -> Vec<(String, String)> {
    let body = &request["body"];
    let field = match wire { Wire::Responses => "input", _ => "messages" };
    let mut results = Vec::new();
    for item in body[field].as_array().unwrap() {
        match wire {
            Wire::Chat if item["role"] == "tool" => results.push((item["tool_call_id"].as_str().unwrap().into(), item["content"].as_str().unwrap().into())),
            Wire::Messages => {
                for block in item["content"].as_array().into_iter().flatten().filter(|block| block["type"] == "tool_result") {
                    results.push((block["tool_use_id"].as_str().unwrap().into(), block["content"].as_str().unwrap().into()));
                }
            }
            Wire::Responses if item["type"] == "function_call_output" => results.push((item["call_id"].as_str().unwrap().into(), item["output"].as_str().unwrap().into())),
            _ => {}
        }
    }
    results
}

fn one_result(wire: Wire, request: &Value, id: &str) -> String {
    let results = native_results(wire, request);
    let matching: Vec<_> = results.iter().filter(|(key, _)| key == id).collect();
    assert_eq!(matching.len(), 1, "exact native tool-result envelope for {id}");
    matching[0].1.clone()
}

pub(super) fn assert_results(wire: Wire, requests: &[Value]) {
    assert_eq!(requests.len(), 8);
    assert!(native_results(wire, &requests[0]).is_empty());
    for sent in requests {
        assert_eq!(sent["path"], wire.path());
        assert!(sent["body"].to_string().len() <= 1_048_576);
    }
    for request in &requests[..6] {
        assert!(!native_results(wire, request).iter().any(|(_, content)| content.contains("tool_loop_refused")), "no earlier envelope may contain a refusal");
    }
    for ordinal in 0..5 {
        let content = one_result(wire, &requests[ordinal + 1], &format!("id-{ordinal}"));
        assert!(content.contains(r#""error":"native failure""#), "callback data must survive warning annotation");
    }
    let first = one_result(wire, &requests[1], "id-0");
    assert!(!first.contains(WARNING), "warning must not precede the second completed failure");
    let second = one_result(wire, &requests[2], "id-1");
    assert_eq!(second.matches(WARNING).count(), 1, "second-result warning must reach the model once in its own native envelope");
    let sixth = one_result(wire, &requests[6], "id-5");
    let refusal: Value = serde_json::from_str(&sixth).unwrap();
    assert_eq!(refusal["status"], "refused");
    assert_eq!(refusal["code"], "tool_loop_refused");
    assert_eq!(refusal["guardrail_refusal"], true);
    assert_eq!(refusal["retryable"], false);
    assert_eq!(refusal["guard"]["tool_call_id"], "id-5");
    assert_eq!(refusal["guard"]["code"], "exact_failure");
    assert_eq!(refusal["guard"]["action"], "refuse_action");
    assert_eq!(refusal["guard"]["observed"], 5);
    assert_eq!(refusal["guard"]["threshold"], 5);
    assert_eq!(native_results(wire, &requests[6]).iter().filter(|(_, content)| content.contains("tool_loop_refused")).count(), 1);
    assert_eq!(serde_json::from_str::<Value>(&one_result(wire, &requests[7], "id-6")).unwrap(), json!({"ok":true}));
}

pub(super) async fn completion(home: &std::path::Path, peer: &Peer, backup: &Peer, wire: Wire) -> CompletionInference {
    let primary = configured(peer, wire).config().clone();
    let mut alternate = configured(backup, wire).config().clone(); alternate.model = "guard-structured-secondary".into();
    let saved = crate::credentials::EndpointStore::open(&home.join("providers")).unwrap().save(Some("structured-secondary"), "Structured secondary", &alternate).unwrap();
    let settings = json!({"fallback_providers":[{"provider":format!("endpoint:{}",saved.id),"model":"guard-structured-secondary"}]});
    crate::settings::ProfileSettings::update(home, settings.as_object().unwrap()).unwrap();
    CompletionInference::open(home, &primary, &InferenceTarget::Chat, None, None).await.unwrap()
}

#[tokio::test]
async fn structured_outputloop_excludes_a_reachable_fallback_before_any_callback() {
    for wire in Wire::ALL {
        let text = json!({"value":loops()}).to_string();
        let primary = Script::new(vec![structured_frame(wire, &text, None)]);
        let peer = Peer::start(primary.clone()).await;
        let secondary = Script::new(vec![structured_frame(wire, r#"{"ok":true}"#, None)]);
        let backup = Peer::start(secondary.clone()).await;
        let home = tempfile::tempdir().unwrap();
        let inference = completion(home.path(), &peer, &backup, wire).await;
        let schema = json!({"type":"object"});
        let mut calls = Vec::new();
        let mut callback = |args| { calls.push(args); Ok(json!({"ok":true})) };
        let tool = StructuredTool {name:"measure",schema:&schema,max_results:1,max_input_bytes:1_048_576};
        let error = inference.complete_json_with_tool("system", "input", "result", &schema, tool, &mut callback).await.unwrap_err();
        assert!(crate::loop_guard::output::is_loop(&error));
        assert!(!crate::provider::can_fallback(&error));
        assert_eq!(primary.sends(), 1);
        assert_eq!(secondary.sends(), 0);
        primary.push(Frame::json(json!({"error":{"type":"authentication_error","message":"synthetic pre-output rejection"}})).status(401));
        let tool = StructuredTool {name:"measure",schema:&schema,max_results:1,max_input_bytes:1_048_576};
        assert_eq!(inference.complete_json_with_tool("system", "input", "result", &schema, tool, &mut callback).await.unwrap(), json!({"ok":true}));
        assert!(calls.is_empty(), "neither logical job may invoke a local tool");
        assert_eq!(primary.sends(), 2);
        assert_eq!(secondary.sends(), 1, "same native secondary must recover the pre-output control");
        let sent = secondary.requests.lock().unwrap();
        assert_eq!(sent[0]["path"], wire.path());
        assert_eq!(sent[0]["body"]["model"], "guard-structured-secondary");
    }
}
