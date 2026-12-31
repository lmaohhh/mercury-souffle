use super::*;
use serde_json::{json, Value};
use std::collections::BTreeMap;

fn authority() -> CuaAuthority {
    CuaAuthority {
        profile_id: "profile".into(),
        session_id: "session".into(),
        actor: "actor".into(),
        execution_generation: 3,
        route_generation: 4,
        connection_generation: 5,
    }
}

fn target() -> CuaTarget {
    CuaTarget {
        pid: 7,
        window_id: 11,
    }
}

fn state_with_token(authority: CuaAuthority, target: CuaTarget) -> CuaState {
    CuaState {
        connection_generation: 5,
        target: Some(target.clone()),
        capture_authority: Some(authority.clone()),
        capture_serial: 9,
        tokens: BTreeMap::from([(
            "som_public".into(),
            ElementBinding {
                authority,
                target,
                capture_serial: 9,
                index: 7,
                driver_token: "s0000002a:7".into(),
            },
        )]),
        ..Default::default()
    }
}

#[test]
fn read_errors_and_malformed_captures_clear_capture_state() {
    let authority = authority();
    let target = target();
    for operation in ["list_windows", "get_window_state"] {
        let mut state = state_with_token(authority.clone(), target.clone());
        let previous_serial = state.capture_serial;
        let error = checked_read_value(
            &mut state,
            operation,
            json!({"isError":true,"structuredContent":{"code":"window_target_not_found"}}),
        )
        .unwrap_err();
        assert_eq!(error.code, "driver_read_failed");
        assert!(state.target.is_none());
        assert!(state.tokens.is_empty());
        assert!(state.capture_serial > previous_serial);
    }

    let mut candidate_tokens = BTreeMap::new();
    let error_snapshot = snapshot_value(
        json!({
            "isError": true,
            "structuredContent": {"elements": [{"element_token":"s0000002a:7"}]}
        }),
        &authority,
        &target,
        10,
        &mut candidate_tokens,
    )
    .unwrap_err();
    assert_eq!(error_snapshot.code, "driver_read_failed");
    assert!(candidate_tokens.is_empty());

    let mut state = state_with_token(authority.clone(), target.clone());
    let error = install_snapshot(
        &mut state,
        json!({"structuredContent":{"elements":[
            {"element_token":"s0000002a:7","role":"button"},
            {"element_token":"not-a-driver-token","role":"button"}
        ]}}),
        &authority,
        &target,
        10,
    )
    .unwrap_err();
    assert_eq!(error.code, "driver_schema_invalid");
    assert!(state.target.is_none());
    assert!(state.tokens.is_empty());
}

#[test]
fn tool_errors_without_explicit_refusal_are_unknown_and_stop_batches() {
    let request = ActionRequest::parse(
        &json!({"action":"click","pid":7,"window_id":11,"x":1,"y":2}),
        false,
    )
    .unwrap();
    let target = target();
    for value in [
        json!({"isError":true}),
        json!({"isError":true,"structuredContent":{"code":"driver_failed","detail":"transport closed"}}),
    ] {
        let (continued, outcome) = input_outcome(&request, &target, "call-unknown", value);
        assert!(!continued);
        assert_eq!(outcome["status"], "unknown_effect");
        assert_eq!(outcome["effect"], "unknown");
        assert_ne!(outcome["status"], "refused");
        assert_eq!(outcome["verified"], Value::Null);
        let mut results = Vec::new();
        let stopped = batch_step_result(&mut results, continued, outcome).unwrap();
        assert_eq!(stopped["status"], "batch_stopped");
        assert_eq!(stopped["results"].as_array().unwrap().len(), 1);
    }

    let structured_error = json!({
        "isError": true,
        "structuredContent": {
            "effect": "unverifiable",
            "verified": false,
            "detail": "read-back unavailable"
        }
    });
    let (continued, outcome) =
        input_outcome(&request, &target, "call-structured-error", structured_error);
    assert!(!continued);
    assert_eq!(outcome["status"], "unknown_effect");
    assert_eq!(outcome["effect"], "unverifiable");
    assert_eq!(outcome["verified"], false);
    assert_eq!(outcome["structuredContent"]["effect"], "unverifiable");
    assert_eq!(outcome["structuredContent"]["verified"], false);
    assert_eq!(
        outcome["structuredContent"]["detail"],
        "read-back unavailable"
    );
    let mut structured_results = Vec::new();
    let stopped = batch_step_result(&mut structured_results, continued, outcome).unwrap();
    assert_eq!(stopped["status"], "batch_stopped");

    let refusal = json!({
        "isError": true,
        "structuredContent": {"refusal": {"code":"target_refused", "message":"no input sent"}}
    });
    let (continued, outcome) = input_outcome(&request, &target, "call-refusal", refusal);
    assert!(!continued);
    assert_eq!(outcome["status"], "refused");
    assert_eq!(outcome["effect"], "unknown");
    assert_eq!(
        outcome["structuredContent"]["refusal"]["code"],
        "target_refused"
    );
}

#[test]
fn approval_preview_contains_requested_input_without_driver_tokens() {
    let context = CuaContext {
        profile_id: "profile".into(),
        session_id: "session".into(),
        actor: "actor".into(),
        execution_generation: 3,
        route_generation: 4,
        approval_mode: "once".into(),
    };
    let click = ActionRequest::parse(
        &json!({"action":"click","pid":7,"window_id":11,"x":12.5,"y":24.25,"button":"right","delivery_mode":"foreground"}),
        false,
    )
    .unwrap();
    let click_preview = click.preview(&context);
    assert_eq!(click_preview["target"], json!({"pid":7,"window_id":11}));
    assert_eq!(click_preview["x"], 12.5);
    assert_eq!(click_preview["y"], 24.25);
    assert_eq!(click_preview["button"], "right");
    assert_eq!(click_preview["delivery_mode"], "foreground");

    let right_click = ActionRequest::parse(
        &json!({"action":"right_click","pid":7,"window_id":11,"x":12,"y":13}),
        false,
    )
    .unwrap();
    assert_eq!(right_click.preview(&context)["button"], "right");

    let drag = ActionRequest::parse(
        &json!({"action":"drag","pid":7,"window_id":11,"from_x":1.5,"from_y":2.5,"to_x":30.5,"to_y":40.5,"button":"middle","modifiers":["ctrl","shift"],"duration_ms":250,"steps":8}),
        false,
    )
    .unwrap();
    let drag_preview = drag.preview(&context);
    for (key, expected) in [
        ("from_x", json!(1.5)),
        ("from_y", json!(2.5)),
        ("to_x", json!(30.5)),
        ("to_y", json!(40.5)),
        ("button", json!("middle")),
        ("modifiers", json!(["ctrl", "shift"])),
        ("duration_ms", json!(250)),
        ("steps", json!(8)),
    ] {
        assert_eq!(drag_preview[key], expected);
    }

    let scroll = ActionRequest::parse(
        &json!({"action":"scroll","pid":7,"window_id":11,"direction":"left","amount":4,"by":"page"}),
        false,
    )
    .unwrap();
    let scroll_preview = scroll.preview(&context);
    assert_eq!(scroll_preview["direction"], "left");
    assert_eq!(scroll_preview["amount"], 4);
    assert_eq!(scroll_preview["by"], "page");

    let key = ActionRequest::parse(
        &json!({"action":"key","pid":7,"window_id":11,"key":"Enter","modifiers":["alt"]}),
        false,
    )
    .unwrap();
    let key_preview = key.preview(&context);
    assert_eq!(key_preview["key"], "Enter");
    assert_eq!(key_preview["modifiers"], json!(["alt"]));

    let typed = ActionRequest::parse(
        &json!({"action":"type","pid":7,"window_id":11,"text":"hello"}),
        false,
    )
    .unwrap();
    assert_eq!(typed.preview(&context)["text"], "hello");

    let set_value = ActionRequest::parse(
        &json!({"action":"set_value","pid":7,"window_id":11,"element_token":"som_public","value":"done"}),
        false,
    )
    .unwrap();
    let value_preview = set_value.preview(&context);
    assert_eq!(value_preview["value"], "done");
    assert_eq!(value_preview["element_token"], "som_public");
    assert!(!value_preview.to_string().contains("s0000002a:7"));
}

#[test]
fn pinned_action_names_and_argument_shapes_are_forwarded_exactly() {
    let target = CuaTarget {
        pid: 7,
        window_id: 11,
    };
    let driver_token = "s0000002a:7";
    let public_token = "som_authority";
    let bindings = BTreeMap::from([(
        public_token.into(),
        ElementBinding {
            authority: CuaAuthority {
                profile_id: "profile".into(),
                session_id: "session".into(),
                actor: "actor".into(),
                execution_generation: 3,
                route_generation: 4,
                connection_generation: 5,
            },
            target: target.clone(),
            capture_serial: 9,
            index: 7,
            driver_token: driver_token.into(),
        },
    )]);

    let click = ActionRequest::parse(
        &json!({"action":"click","pid":7,"window_id":11,"element_token":public_token}),
        false,
    )
    .unwrap();
    assert_eq!(
        click.driver_call(&target, &bindings).unwrap(),
        (
            "click",
            json!({"pid":7,"window_id":11,"element_token":driver_token,"button":"left","delivery_mode":"background"})
        )
    );
    let right_click = ActionRequest::parse(
        &json!({"action":"right_click","pid":7,"window_id":11,"x":12,"y":13,"modifiers":["ctrl"]}),
        false,
    )
    .unwrap();
    assert_eq!(
        right_click.driver_call(&target, &bindings).unwrap(),
        (
            "click",
            json!({"pid":7,"window_id":11,"x":12.0,"y":13.0,"button":"right","delivery_mode":"background","modifier":["ctrl"]})
        )
    );
    let middle_click = ActionRequest::parse(
        &json!({"action":"middle_click","pid":7,"window_id":11,"x":12,"y":13}),
        false,
    )
    .unwrap();
    assert_eq!(
        middle_click.driver_call(&target, &bindings).unwrap(),
        (
            "click",
            json!({"pid":7,"window_id":11,"x":12.0,"y":13.0,"button":"middle","delivery_mode":"background"})
        )
    );
    let double_click = ActionRequest::parse(
        &json!({"action":"double_click","pid":7,"window_id":11,"element_token":public_token,"modifiers":["alt"]}),
        false,
    )
    .unwrap();
    assert_eq!(
        double_click.driver_call(&target, &bindings).unwrap(),
        (
            "click",
            json!({"pid":7,"window_id":11,"element_token":driver_token,"button":"left","count":2,"modifier":["alt"],"delivery_mode":"background"})
        )
    );
    let typed = ActionRequest::parse(
        &json!({"action":"type","pid":7,"window_id":11,"element_token":public_token,"text":"abc"}),
        false,
    )
    .unwrap();
    assert_eq!(
        typed.driver_call(&target, &bindings).unwrap(),
        (
            "type_text",
            json!({"pid":7,"window_id":11,"element_token":driver_token,"text":"abc","delivery_mode":"background"})
        )
    );
    let key = ActionRequest::parse(
        &json!({"action":"key","pid":7,"window_id":11,"element_token":public_token,"key":"Enter","modifiers":["ctrl"]}),
        false,
    )
    .unwrap();
    assert_eq!(
        key.driver_call(&target, &bindings).unwrap(),
        (
            "press_key",
            json!({"pid":7,"window_id":11,"element_token":driver_token,"key":"Enter","modifiers":["ctrl"],"delivery_mode":"background"})
        )
    );
    let drag = ActionRequest::parse(
        &json!({"action":"drag","pid":7,"window_id":11,"from_x":1,"from_y":2,"to_x":3,"to_y":4,"modifiers":["ctrl"]}),
        false,
    )
    .unwrap();
    let (_, drag_args) = drag.driver_call(&target, &bindings).unwrap();
    assert_eq!(drag_args["from_x"], 1.0);
    assert_eq!(drag_args["to_y"], 4.0);
    assert_eq!(drag_args["modifier"], json!(["ctrl"]));
    assert!(drag_args.get("element_token").is_none());

    let capture = ActionRequest::parse(
        &json!({"action":"capture","pid":7,"window_id":11,"mode":"vision"}),
        false,
    )
    .unwrap();
    assert_eq!(
        capture.driver_call(&target, &bindings).unwrap(),
        (
            "get_window_state",
            json!({"pid":7,"window_id":11,"include_screenshot":true,"include_accessibility_tree":true,"tree_format":"elements"})
        )
    );
    let scroll = ActionRequest::parse(
        &json!({"action":"scroll","pid":7,"window_id":11,"direction":"down","amount":2,"by":"page","x":10,"y":20}),
        false,
    )
    .unwrap();
    assert_eq!(
        scroll.driver_call(&target, &bindings).unwrap(),
        (
            "scroll",
            json!({"pid":7,"window_id":11,"direction":"down","amount":2,"by":"page","x":10.0,"y":20.0,"delivery_mode":"background"})
        )
    );
    let set_value = ActionRequest::parse(
        &json!({"action":"set_value","pid":7,"window_id":11,"element_token":public_token,"value":"done"}),
        false,
    )
    .unwrap();
    assert_eq!(
        set_value.driver_call(&target, &bindings).unwrap(),
        (
            "set_value",
            json!({"pid":7,"window_id":11,"element_token":driver_token,"value":"done","delivery_mode":"background"})
        )
    );
}

#[test]
fn driver_call_rejects_missing_malformed_and_mismatched_bindings() {
    let target = target();
    let request = ActionRequest::parse(
        &json!({"action":"type","pid":7,"window_id":11,"element_token":"som_public","text":"abc"}),
        false,
    )
    .unwrap();
    assert_eq!(
        request
            .driver_call(&target, &BTreeMap::new())
            .unwrap_err()
            .code,
        "stale_token"
    );
    let mut state = state_with_token(authority(), target.clone());
    state.tokens.get_mut("som_public").unwrap().driver_token = "not-a-driver-token".into();
    assert_eq!(
        request
            .driver_call(&target, &state.tokens)
            .unwrap_err()
            .code,
        "stale_token"
    );
    state.tokens.get_mut("som_public").unwrap().driver_token = "s0000002a:8".into();
    assert_eq!(
        request
            .driver_call(&target, &state.tokens)
            .unwrap_err()
            .code,
        "stale_token"
    );
    state.tokens.get_mut("som_public").unwrap().driver_token = "s0000002a:7".into();
    assert_eq!(
        request.driver_call(&target, &state.tokens).unwrap(),
        (
            "type_text",
            json!({"pid":7,"window_id":11,"element_token":"s0000002a:7","text":"abc","delivery_mode":"background"})
        )
    );
}

#[test]
fn driver_drag_keeps_optional_fields_and_the_singular_modifier() {
    let request = ActionRequest::parse(
        &json!({"action":"drag","pid":7,"window_id":11,"from_x":1,"from_y":2,"to_x":3,"to_y":4,
            "duration_ms":0,"steps":1,"modifiers":["alt"],"button":"middle","delivery_mode":"foreground"}),
        false,
    )
    .unwrap();
    assert_eq!(
        request.driver_call(&target(), &BTreeMap::new()).unwrap(),
        (
            "drag",
            json!({"pid":7,"window_id":11,"from_x":1.0,"from_y":2.0,"to_x":3.0,"to_y":4.0,
                "duration_ms":0,"steps":1,"modifier":["alt"],"button":"middle","delivery_mode":"foreground"})
        )
    );
}

#[test]
fn driver_pointer_arguments_keep_optional_addressing_action_specific() {
    let target = target();
    let key = ActionRequest::parse(
        &json!({"action":"key","pid":7,"window_id":11,"key":"Enter","modifiers":["ctrl"]}),
        false,
    )
    .unwrap();
    assert_eq!(
        key.driver_call(&target, &BTreeMap::new()).unwrap(),
        (
            "press_key",
            json!({"pid":7,"window_id":11,"key":"Enter","modifiers":["ctrl"],"delivery_mode":"background"})
        )
    );
    let scroll = ActionRequest::parse(
        &json!({"action":"scroll","pid":7,"window_id":11,"element_token":"som_public","x":10,"y":20,"direction":"up"}),
        false,
    )
    .unwrap();
    let state = state_with_token(authority(), target.clone());
    assert_eq!(
        scroll.driver_call(&target, &state.tokens).unwrap(),
        (
            "scroll",
            json!({"pid":7,"window_id":11,"element_token":"s0000002a:7","x":10.0,"y":20.0,
                "direction":"up","amount":3,"by":"line","delivery_mode":"background"})
        )
    );
}

#[test]
fn unsupported_action_fields_are_refused_instead_of_silently_ignored() {
    assert!(ActionRequest::parse(
        &json!({"action":"double_click","pid":7,"window_id":11,"element_token":"som_x","button":"right"}),
        false,
    )
    .is_err());
    assert!(ActionRequest::parse(
        &json!({"action":"right_click","pid":7,"window_id":11,"x":1,"y":2,"button":"left"}),
        false,
    )
    .is_err());
    assert!(ActionRequest::parse(
        &json!({"action":"type","pid":7,"window_id":11,"text":"x","modifiers":["ctrl"]}),
        false,
    )
    .is_err());
    assert!(ActionRequest::parse(
        &json!({"action":"click","pid":7,"window_id":11,"x":1,"y":2,"button":42}),
        false,
    )
    .is_err());
    assert!(ActionRequest::parse(
        &json!({"action":"click","pid":7,"window_id":11,"element_token":"som_x","x":1,"y":2}),
        false,
    )
    .is_err());
    assert!(ActionRequest::parse(
        &json!({"action":"click","pid":7,"window_id":11,"element_token":"som_x","direction":"down"}),
        false,
    )
    .is_err());
    assert!(ActionRequest::parse(
        &json!({"action":"set_value","pid":7,"window_id":11,"element_token":"som_x","value":"x","x":1,"y":2}),
        false,
    )
    .is_err());
    assert!(ActionRequest::parse(
        &json!({"action":"click","pid":7,"window_id":11,"x":1,"y":2,"delivery_mode":"foreground","bring_to_front":true}),
        false,
    )
    .is_err());
    assert!(ActionRequest::parse(
        &json!({"action":"capture","pid":7,"window_id":11,"mode":42}),
        false,
    )
    .is_err());
    assert!(ActionRequest::parse(
        &json!({"action":"click","pid":7,"window_id":11,"x":1,"y":2,"delivery_mode":42}),
        false,
    )
    .is_err());
    assert!(ActionRequest::parse(
        &json!({"action":"scroll","pid":7,"window_id":11,"direction":"down","amount":"3"}),
        false,
    )
    .is_err());
    assert!(ActionRequest::parse(&json!({"action":"list_windows","pid":7}), false,).is_err());
}
