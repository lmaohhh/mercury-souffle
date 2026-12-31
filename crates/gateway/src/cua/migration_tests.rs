//! Literal gateway contract oracles; no driver executable is launched.
use super::*;
use std::{collections::VecDeque, sync::Mutex as StdMutex};

type Step = (&'static str, Value, Value);

#[derive(Clone, Default)]
struct Peer(Arc<StdMutex<VecDeque<Step>>>);

impl Peer {
    fn expect(&self, name: &'static str, args: Value, result: Value) {
        self.0.lock().unwrap().push_back((name, args, result));
    }

    fn respond(&self, name: &str, args: &Value) -> Result<Value> {
        let (expected_name, expected_args, result) = self.0.lock().unwrap()
            .pop_front().expect("unexpected physical dispatch");
        assert_eq!(name, expected_name);
        assert_eq!(args, &expected_args);
        Ok(result)
    }

    fn drained(&self) {
        assert!(self.0.lock().unwrap().is_empty());
    }
}

async fn fixture() -> (Vec<ExternalTool>, Peer) {
    let peer = Peer::default();
    let responder = peer.clone();
    let cua = Arc::new(ProfileCua::for_test("profile",
        Some(DriverConfig::for_test(PathBuf::new()))));
    {
        let mut state = cua.state.lock().await;
        state.session = Some(CuaSession::Scripted(Box::new(move |name, args| {
            responder.respond(name, args)
        })));
        state.connection_generation = 1;
    }
    (cua.external_tools("session", "actor", 1, 1, "once"), peer)
}

async fn invoke_decision(tool: &ExternalTool, args: Value, decision: Option<bool>) -> (bool, Value) {
    let call = ToolCall { id: "literal-call".into(),
        name: tool.spec["function"]["name"].as_str().unwrap().into(),
        arguments: args.to_string() };
    let (events, receiver) = async_channel::unbounded();
    let approval = async move {
        if let Some(answer_value) = decision {
            let Event::Approval { answer, .. } = receiver.recv().await.unwrap() else {
                panic!("expected approval");
            };
            answer.send(answer_value).await.unwrap();
        } else {
            receiver.close();
        }
    };
    let (outcome, ()) = tokio::join!(
        (tool.handler)(call, events, CancellationToken::new()), approval);
    outcome.unwrap()
}

async fn invoke(tool: &ExternalTool, args: Value, approve: bool) -> (bool, Value) {
    invoke_decision(tool, args, approve.then_some(true)).await
}

#[tokio::test]
async fn denied_approval_and_off_mode_never_dispatch_input() {
    let (tools, peer) = fixture().await;
    capture(&tools[0], &peer).await;
    let (ok, result) = invoke_decision(&tools[0],
        json!({"action":"click","pid":7,"window_id":11,"x":1,"y":2}),Some(false)).await;
    assert!(!ok); assert_eq!(result["status"],"denied");
    assert_eq!(result["error"]["code"],"approval_denied");
    peer.drained();
    let cua = Arc::new(ProfileCua::for_test("profile",Some(DriverConfig::for_test(PathBuf::new()))));
    let off = cua.external_tools("session","actor",1,1,"off");
    let (ok, result) = invoke(&off[0],
        json!({"action":"click","pid":7,"window_id":11,"x":1,"y":2}),false).await;
    assert!(!ok); assert_eq!(result["error"]["code"],"approval_required");
    assert!(cua.state.lock().await.session.is_none());
}

fn capture_reply(image: bool) -> Value {
    let mut value = json!({"isError":false,"structuredContent":{"elements":[
        {"role":"button","label":"Save","element_token":"s0000002a:7"}
    ]},"opaque":{"keep":true}});
    if image {
        value["content"] = json!([{"type":"image","mimeType":"image/png","data":"fixture-image"}]);
    }
    value
}

async fn capture(tool: &ExternalTool, peer: &Peer) -> Value {
    peer.expect("get_window_state", json!({"pid":7,"window_id":11,
        "include_screenshot":true,"include_accessibility_tree":true,"tree_format":"elements"}),
        capture_reply(true));
    let (ok, snapshot) = invoke(tool, json!({"action":"capture","pid":7,"window_id":11}), false).await;
    assert!(ok);
    snapshot
}

#[test]
fn metadata_accepts_only_the_literal_legacy_invocation() {
    let path = std::env::temp_dir().join(format!("mercury-cua-legacy-{}.fixture", std::process::id()));
    fs::write(&path, b"never executed").unwrap();
    let config = DriverConfig::metadata(path.clone(), "cua-driver", "0.88.2").unwrap();
    assert_eq!(config.mcp_args, ["mcp", "--legacy-mcp"]);
    for args in [vec![], vec!["mcp"], vec!["--legacy-mcp","mcp"],
        vec!["mcp","--legacy-mcp","--embedded"], vec!["mcp","--text-only"],
        vec!["mcp","--legacy-mcp","--socket","other"],
        vec!["mcp","--legacy-mcp","--grant","browser"],
        vec!["mcp","--legacy-mcp","--foreground"]] {
        let mut invalid = config.clone();
        invalid.mcp_args = args.into_iter().map(str::to_owned).collect();
        assert_eq!(invalid.validate().unwrap_err().code, "driver_invocation_mismatch");
    }
    fs::remove_file(path).unwrap();
}

fn eight_specs() -> Vec<Value> {
    // Intentionally independent of REQUIRED_DRIVER_TOOLS and DRIVER_PREFIX.
    ["trusted__list_windows","trusted__get_window_state","trusted__click",
     "trusted__drag","trusted__scroll","trusted__type_text","trusted__press_key",
     "trusted__set_value"].into_iter().map(|name| {
        json!({"function":{"name":name,"parameters":{"type":"object"}}})
    }).collect()
}

#[test]
fn live_inventory_requires_eight_legacy_names_not_standalone_double_click() {
    let specs = eight_specs();
    assert_eq!(validate_live_schema(&specs).unwrap(), BTreeSet::from([
        "list_windows".to_owned(),"get_window_state".to_owned(),"click".to_owned(),
        "drag".to_owned(),"scroll".to_owned(),"type_text".to_owned(),
        "press_key".to_owned(),"set_value".to_owned()]));
    for missing in 0..8 {
        let mut incomplete = specs.clone();
        let removed = incomplete.remove(missing);
        let error = validate_live_schema(&incomplete).unwrap_err();
        assert_eq!(error.code, "driver_capabilities_missing");
        assert_eq!(error.details["missing"], json!([
            removed["function"]["name"].as_str().unwrap().strip_prefix("trusted__").unwrap()]));
    }
    let mut extra = specs.clone();
    extra.push(json!({"function":{"name":"trusted__optional","parameters":{}}}));
    assert!(validate_live_schema(&extra).is_ok());
    assert!(validate_live_schema(&[
        json!({"function":{"name":"trusted__apps","parameters":{}}}),
        json!({"function":{"name":"trusted__computer","parameters":{}}})]).is_err());
    let mut duplicate = specs.clone();
    duplicate.push(specs[0].clone());
    assert_eq!(validate_live_schema(&duplicate).unwrap_err().code, "driver_schema_invalid");
    for bad in [Value::Null, json!("not-object")] {
        let mut malformed = specs.clone();
        malformed[0]["function"]["parameters"] = bad;
        assert_eq!(validate_live_schema(&malformed).unwrap_err().code, "driver_schema_invalid");
    }
}

#[tokio::test]
async fn both_public_capture_actions_use_supported_flags_and_keep_structured_tokens() {
    let (tools, peer) = fixture().await;
    for (mode, screenshot) in [(None, true), (Some("vision"), true), (Some("ax"), false)] {
        for action in ["capture", "state"] {
            peer.expect("get_window_state", json!({"pid":7,"window_id":11,
                "include_screenshot":screenshot,"include_accessibility_tree":true,"tree_format":"elements"}),
                capture_reply(screenshot));
            let mut args = json!({"action":action,"pid":7,"window_id":11});
            if let Some(mode) = mode { args["mode"] = mode.into(); }
            let (ok, snapshot) = invoke(&tools[0], args, false).await;
            assert!(ok);
            assert_eq!(snapshot["status"], if action == "capture" { "captured" } else { "state" });
            assert!(snapshot["elements"][0]["element_token"].as_str().unwrap().starts_with("som_"));
            assert!(snapshot["driver"]["structuredContent"]["elements"][0].get("element_token").is_none());
            assert_eq!(snapshot["driver"]["opaque"], json!({"keep":true}));
            if screenshot {
                assert_eq!(snapshot["driver"]["content"][0]["data"], "fixture-image");
            } else {
                assert!(snapshot["driver"].get("content").is_none());
            }
            let parsed = ActionRequest::parse(&json!({"action":action,"pid":7,"window_id":11,
                "mode":if screenshot {"vision"} else {"ax"}}), false).unwrap();
            let (name, args) = parsed.driver_call(&CuaTarget {pid:7,window_id:11}, &BTreeMap::new()).unwrap();
            assert_eq!(name, "get_window_state");
            assert_eq!(args, json!({"pid":7,"window_id":11,"include_screenshot":screenshot,
                "include_accessibility_tree":true,"tree_format":"elements"}));
        }
    }
    peer.drained();
}

#[tokio::test]
async fn public_double_click_becomes_left_click_count_two_for_both_addresses() {
    let (tools, peer) = fixture().await;
    for token_address in [false, true] {
        let snapshot = capture(&tools[0], &peer).await;
        let mut args = json!({"action":"double_click","pid":7,"window_id":11,
            "modifiers":["alt"],"delivery_mode":"foreground"});
        let mut expected = json!({"pid":7,"window_id":11,"button":"left","count":2,
            "modifier":["alt"],"delivery_mode":"foreground"});
        if token_address {
            args["element_token"] = snapshot["elements"][0]["element_token"].clone();
            expected["element_token"] = "s0000002a:7".into();
        } else {
            args["x"] = json!(12.5); args["y"] = json!(13.5);
            expected["x"] = json!(12.5); expected["y"] = json!(13.5);
        }
        peer.expect("click", expected, json!({"isError":false}));
        let (ok, result) = invoke(&tools[0], args, true).await;
        assert!(ok); assert_eq!(result["status"], "applied");
        assert_eq!(result["effect"], "acknowledged"); assert_eq!(result["verified"], Value::Null);
    }
    for forbidden in ["count","hold","button","capture_mode","include_screenshot"] {
        let mut args = json!({"action":"double_click","pid":7,"window_id":11,"x":1,"y":2});
        args[forbidden] = json!(2);
        let (ok, result) = invoke(&tools[0], args, false).await;
        assert!(!ok); assert_eq!(result["error"]["code"], "invalid_arguments");
    }
    peer.drained();
}

#[tokio::test]
async fn public_remaining_inputs_keep_their_exact_literal_wire_contracts() {
    let (tools, peer) = fixture().await;
    let cases = [
        (json!({"action":"click","pid":7,"window_id":11,"x":1.5,"y":2.5}), "click",
         json!({"pid":7,"window_id":11,"x":1.5,"y":2.5,"button":"left","delivery_mode":"background"})),
        (json!({"action":"right_click","pid":7,"window_id":11,"x":1.5,"y":2.5,"modifiers":["ctrl"]}), "click",
         json!({"pid":7,"window_id":11,"x":1.5,"y":2.5,"button":"right","modifier":["ctrl"],"delivery_mode":"background"})),
        (json!({"action":"middle_click","pid":7,"window_id":11,"x":1.5,"y":2.5}), "click",
         json!({"pid":7,"window_id":11,"x":1.5,"y":2.5,"button":"middle","delivery_mode":"background"})),
        (json!({"action":"drag","pid":7,"window_id":11,"from_x":1.5,"from_y":2.5,"to_x":3.5,"to_y":4.5,
            "duration_ms":0,"steps":1,"button":"middle","modifiers":["shift"],"delivery_mode":"foreground"}), "drag",
         json!({"pid":7,"window_id":11,"from_x":1.5,"from_y":2.5,"to_x":3.5,"to_y":4.5,
            "duration_ms":0,"steps":1,"button":"middle","modifier":["shift"],"delivery_mode":"foreground"})),
        (json!({"action":"scroll","pid":7,"window_id":11,"direction":"left","by":"page","amount":4}), "scroll",
         json!({"pid":7,"window_id":11,"direction":"left","by":"page","amount":4,"delivery_mode":"background"})),
        (json!({"action":"type","pid":7,"window_id":11,"text":"hello"}), "type_text",
         json!({"pid":7,"window_id":11,"text":"hello","delivery_mode":"background"})),
        (json!({"action":"key","pid":7,"window_id":11,"key":"Enter","modifiers":["ctrl"]}), "press_key",
         json!({"pid":7,"window_id":11,"key":"Enter","modifiers":["ctrl"],"delivery_mode":"background"})),
    ];
    for (args, name, expected) in cases {
        capture(&tools[0], &peer).await;
        peer.expect(name, expected, json!({}));
        let (ok, result) = invoke(&tools[0], args, true).await;
        assert!(ok); assert_eq!(result["verified"], Value::Null);
    }
    let snapshot = capture(&tools[0], &peer).await;
    peer.expect("set_value", json!({"pid":7,"window_id":11,"element_token":"s0000002a:7",
        "value":"done","delivery_mode":"background"}), json!({"structuredContent":{"effect":"unverifiable","verified":false}}));
    let (ok, result) = invoke(&tools[0], json!({"action":"set_value","pid":7,"window_id":11,
        "element_token":snapshot["elements"][0]["element_token"],"value":"done"}), true).await;
    assert!(ok); assert_eq!(result["effect"], "unverifiable"); assert_eq!(result["verified"], false);
    peer.expect("list_windows", json!({}), json!({"structuredContent":{"windows":[]}}));
    let (ok, listing) = invoke(&tools[0], json!({"action":"list_windows"}), false).await;
    assert!(ok); assert_eq!(listing["windows"], json!({"structuredContent":{"windows":[]}}));
    peer.drained();
}
