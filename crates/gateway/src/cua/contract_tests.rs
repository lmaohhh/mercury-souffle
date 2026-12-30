use super::*;
use std::{collections::VecDeque, sync::Mutex as StdMutex};

type DriverStep = (&'static str, Value, Value);

#[derive(Clone, Default)]
struct ScriptedDriver(Arc<StdMutex<VecDeque<DriverStep>>>);

impl ScriptedDriver {
    fn expect(&self, name: &'static str, arguments: Value, result: Value) {
        self.0.lock().unwrap().push_back((name, arguments, result));
    }

    fn call(&self, name: &str, arguments: &Value) -> Value {
        let (expected_tool, expected_arguments, result) = self
            .0
            .lock()
            .unwrap()
            .pop_front()
            .expect("unexpected driver dispatch");
        assert_eq!(name, expected_tool);
        assert_eq!(arguments, &expected_arguments);
        result
    }

    fn assert_drained(&self) {
        assert!(self.0.lock().unwrap().is_empty());
    }
}

async fn fixture() -> (Vec<ExternalTool>, ScriptedDriver) {
    let driver = ScriptedDriver::default();
    let responder = driver.clone();
    // The enabled tool handlers use an in-process script; no executable is available.
    let cua = Arc::new(ProfileCua::for_test(
        "profile",
        Some(DriverConfig::for_test(PathBuf::new())),
    ));
    {
        let mut state = cua.state.lock().await;
        state.session = Some(CuaSession::Scripted(Box::new(move |name, arguments| {
            Ok(responder.call(name, arguments))
        })));
        state.connection_generation = 1;
    }
    (cua.external_tools("session", "actor", 1, 1, "once"), driver)
}

fn call(tool: &ExternalTool, arguments: String) -> ToolCall {
    ToolCall {
        id: "fixture-call".into(),
        name: tool.spec["function"]["name"].as_str().unwrap().into(),
        arguments,
    }
}

async fn without_approval(tool: &ExternalTool, arguments: String) -> (bool, Value) {
    let (events, receiver) = async_channel::unbounded();
    receiver.close(); // An unexpected approval request fails immediately.
    (tool.handler)(call(tool, arguments), events, CancellationToken::new())
        .await
        .unwrap()
}

async fn assert_refused(tool: &ExternalTool, arguments: &str, code: &str, details: Value) {
    let (approved, result) = without_approval(tool, arguments.to_owned()).await;
    assert!(!approved);
    assert_eq!(result["status"], "refused");
    assert_eq!(result["error"]["code"], code);
    assert_eq!(result["error"]["details"], details);
}

#[test]
fn both_tools_advertise_closed_discriminated_action_schemas() {
    let single = tool_spec();
    let batch = batch_spec();
    let single_description = single["function"]["description"].as_str().unwrap();
    let batch_description = batch["function"]["description"].as_str().unwrap();
    assert!(single_description.contains("Capture the exact target first"));
    assert!(single_description.contains(
        r#"{"action":"scroll","pid":7,"window_id":11,"direction":"down","amount":2} is valid"#
    ));
    assert!(
        single_description.contains(r#"{"action":"capture","pid":7,"window_id":11,"amount":2}"#)
    );
    assert!(single_description.contains(r#"{"action":"list_windows","amount":2}"#));
    assert!(
        batch_description.contains(
            r#"{"actions":[{"action":"list_windows","amount":2}]} (amount is scroll-only)"#
        )
    );

    let schema = &single["function"]["parameters"];
    let envelope = &batch["function"]["parameters"];
    assert_eq!(schema["type"], "object");
    assert_eq!(schema["required"], json!(["action"]));
    assert_eq!(envelope["additionalProperties"], false);
    assert_eq!(envelope["required"], json!(["actions"]));
    assert_eq!(envelope["properties"]["actions"]["minItems"], 1);
    assert_eq!(envelope["properties"]["actions"]["maxItems"], 8);
    assert_eq!(&envelope["properties"]["actions"]["items"], schema);

    let mut actions = BTreeSet::new();
    for variant in schema["oneOf"].as_array().unwrap() {
        let fields = variant["properties"].as_object().unwrap();
        let action = fields["action"]["const"].as_str().unwrap();
        assert!(actions.insert(action));
        assert_eq!(variant["type"], "object");
        assert_eq!(variant["additionalProperties"], false);
        assert_eq!(fields.contains_key("amount"), action == "scroll");
        let required = &variant["required"];
        if action == "list_windows" {
            assert_eq!(fields.len(), 1);
            assert_eq!(required, &json!(["action"]));
        } else if matches!(action, "capture" | "state") {
            assert_eq!(fields.len(), 4);
            assert!(fields.contains_key("mode"));
            assert_eq!(required, &json!(["action", "pid", "window_id"]));
        } else if action == "scroll" {
            assert_eq!(
                fields["amount"],
                json!({"type":"integer","minimum":1,"maximum":50})
            );
            assert_eq!(
                required,
                &json!(["action", "pid", "window_id", "direction"])
            );
        }
    }
    assert_eq!(
        actions,
        BTreeSet::from([
            "capture",
            "list_windows",
            "state",
            "click",
            "double_click",
            "right_click",
            "middle_click",
            "drag",
            "scroll",
            "type",
            "key",
            "set_value",
        ])
    );
}

#[tokio::test]
async fn capture_and_listing_refuse_amount_before_dispatch() {
    let (tools, driver) = fixture().await;
    for (arguments, action, allowed, received) in [
        (
            r#"{"action":"capture","pid":7,"window_id":11,"amount":2}"#,
            "capture",
            json!(["action", "pid", "window_id", "mode"]),
            json!(["action", "amount", "pid", "window_id"]),
        ),
        (
            r#"{"action":"list_windows","amount":2}"#,
            "list_windows",
            json!(["action"]),
            json!(["action", "amount"]),
        ),
    ] {
        assert_refused(
            &tools[0],
            arguments,
            "invalid_arguments",
            json!({
                "action": action,
                "allowed_fields": allowed,
                "received_fields": received,
                "retryable": false,
                "driver_called": false,
            }),
        )
        .await;
    }
    driver.assert_drained();
}

#[tokio::test]
async fn invalid_batch_step_refuses_before_approval_or_any_driver_call() {
    let (tools, driver) = fixture().await;
    let arguments = json!({"actions":[
        {"action":"capture","pid":7,"window_id":11},
        {"action":"list_windows","amount":2},
        {"action":"click","pid":7,"window_id":11,"x":1,"y":2},
    ]});
    assert_refused(
        &tools[1],
        &arguments.to_string(),
        "invalid_arguments",
        json!({
            "action": "list_windows",
            "action_index": 1,
            "allowed_fields": ["action"],
            "received_fields": ["action", "amount"],
            "retryable": false,
            "driver_called": false,
        }),
    )
    .await;
    driver.assert_drained();
}

#[tokio::test]
async fn batch_rejects_extra_envelope_fields_instead_of_ignoring_them() {
    let (tools, driver) = fixture().await;
    assert_refused(
        &tools[1],
        r#"{"actions":[{"action":"list_windows"}],"amount":2}"#,
        "invalid_arguments",
        json!({
            "action": null,
            "allowed_fields": ["actions"],
            "received_fields": ["actions", "amount"],
            "retryable": false,
            "driver_called": false,
        }),
    )
    .await;
    driver.assert_drained();
}

async fn capture(tool: &ExternalTool, driver: &ScriptedDriver) -> Value {
    driver.expect(
        "get_window_state",
        json!({"pid":7,"window_id":11,"include_screenshot":true,"include_accessibility_tree":true,"tree_format":"elements"}),
        json!({"structuredContent":{"elements":[{"element_token":"s0000002a:7","role":"button"}]}}),
    );
    let arguments = json!({"action":"capture","pid":7,"window_id":11});
    let (ok, result) = without_approval(tool, arguments.to_string()).await;
    assert!(ok);
    assert_eq!(result["status"], "captured");
    assert_eq!(result["target"], json!({"pid":7,"window_id":11}));
    result
}

async fn approved_input(tool: &ExternalTool, arguments: Value) -> Value {
    let request = call(tool, arguments.to_string());
    let (events, receiver) = async_channel::unbounded();
    let approve = async move {
        let Event::Approval { answer, .. } = receiver.recv().await.unwrap() else {
            panic!("expected input approval");
        };
        answer.send(true).await.unwrap();
    };
    let (outcome, ()) = tokio::join!(
        (tool.handler)(request, events, CancellationToken::new()),
        approve
    );
    let (ok, result) = outcome.unwrap();
    assert!(ok);
    assert_eq!(result["status"], "applied");
    result
}

#[tokio::test]
async fn capture_then_click_uses_the_returned_element_binding() {
    let (tools, driver) = fixture().await;
    let tool = &tools[0];
    let snapshot = capture(tool, &driver).await;
    let element = snapshot["elements"][0]["element_token"].as_str().unwrap();
    assert!(element.starts_with("som_"));
    driver.expect(
        "click",
        json!({"pid":7,"window_id":11,"element_token":"s0000002a:7","button":"left","delivery_mode":"background"}),
        json!({"isError":false,"structuredContent":{"effect":"applied","verified":true}}),
    );
    let arguments = json!({"action":"click","pid":7,"window_id":11,"element_token":element});
    let result = approved_input(tool, arguments).await;
    assert_eq!(result["verified"], true);
    driver.assert_drained();
}

#[tokio::test]
async fn approved_scroll_dispatches_the_explicit_amount() {
    let (tools, driver) = fixture().await;
    let tool = &tools[0];
    capture(tool, &driver).await;
    driver.expect(
        "scroll",
        json!({"pid":7,"window_id":11,"direction":"down","amount":2,"by":"line","delivery_mode":"background"}),
        json!({"isError":false}),
    );
    let arguments = json!({"action":"scroll","pid":7,"window_id":11,"direction":"down","amount":2});
    approved_input(tool, arguments).await;
    driver.assert_drained();
}
