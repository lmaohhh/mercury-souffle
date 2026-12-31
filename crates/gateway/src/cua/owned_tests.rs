//! Owned payload parity and exact-bound regressions; no timings are asserted.
use super::*;

fn authority() -> CuaAuthority {
    CuaAuthority {profile_id:"profile".into(),session_id:"session".into(),actor:"actor".into(),
        execution_generation:3,route_generation:4,connection_generation:5}
}
fn target() -> CuaTarget {CuaTarget {pid:7,window_id:11}}

// Also consumable by a sibling test-only benchmark overlay through invoke/Scripted.
pub(super) fn sample_capture(elements: usize, image_bytes: usize) -> Value {
    let rows: Vec<_> = (0..elements).map(|index| json!({"role":"button","label":format!("Save é {index}"),
        "frame":{"x":1.5,"y":2.5,"width":30,"height":40},
        "element_token":format!("s0000002a:{}",index+7)})).collect();
    json!({"isError":false,"structuredContent":{"elements":rows},
        "content":[{"type":"image","mimeType":"image/png","data":"A".repeat(image_bytes)}],
        "unknown":{"keep":[null,false,7,"é\\\""],"element_token":"private"}})
}

#[test]
fn owned_snapshot_matches_literal_golden_and_exact_key_redaction() {
    let value = json!({"structuredContent":{"elements":[{"role":"button","label":"Save",
        "element_token":"s0000002a:7","frame":{"x":1}}]},
        "elements":[{"element_token":"s0000002a:99"}],
        "content":[{"type":"image","data":"opaque-image","mimeType":"image/png"}],
        "unknown":{"element_token":"remove","element_tokens":"keep","nested":[{"element_token":7,"keep":false}],
            "opaque":"element_token is text"}});
    let mut tokens = BTreeMap::new();
    let snapshot = snapshot_value(value,&authority(),&target(),9,&mut tokens).unwrap();
    assert_eq!(snapshot,json!({"status":"captured","target":{"pid":7,"window_id":11},"capture_serial":9,
        "elements":[{"role":"button","label":"Save","frame":{"x":1},
            "element_token":"som_6ddbc153d1b71d42ba469a184efea89d"}],
        "driver":{"structuredContent":{"elements":[{"role":"button","label":"Save","frame":{"x":1}}]},
            "elements":[{}],"content":[{"type":"image","data":"opaque-image","mimeType":"image/png"}],
            "unknown":{"element_tokens":"keep","nested":[{"keep":false}],"opaque":"element_token is text"}},
        "authority":{"profile_id":"profile","session_id":"session","actor":"actor",
            "execution_generation":3,"route_generation":4,"connection_generation":5},
        "next_step":"use_element_token_or_capture_again"}));
    let binding = &tokens["som_6ddbc153d1b71d42ba469a184efea89d"];
    assert_eq!(binding.index,7); assert_eq!(binding.driver_token,"s0000002a:7");
    assert_eq!(binding.authority,authority()); assert_eq!(binding.target,target());
    assert_eq!(binding.capture_serial,9);
}

#[test]
fn owned_read_and_snapshot_preserve_large_string_storage() {
    let value = sample_capture(64,1024*1024);
    let image = value["content"][0]["data"].as_str().unwrap().as_ptr();
    let mut state = CuaState::default();
    let value = checked_read_value(&mut state,"get_window_state",value).unwrap();
    assert_eq!(value["content"][0]["data"].as_str().unwrap().as_ptr(),image);
    let snapshot = install_snapshot(&mut state,value,&authority(),&target(),9).unwrap();
    assert_eq!(snapshot["driver"]["content"][0]["data"].as_str().unwrap().as_ptr(),image);
    assert_eq!(snapshot["elements"].as_array().unwrap().len(),64);
    assert_eq!(state.tokens.len(),64);
}

fn sized_capture(bytes: usize) -> Value {
    let mut value = json!({"structuredContent":{"elements":[]},"padding":""});
    let overhead = value.to_string().len();
    value["padding"] = "x".repeat(bytes-overhead).into();
    assert_eq!(value.to_string().len(),bytes);
    value
}

#[test]
fn exact_original_compact_byte_and_element_limits_remain() {
    for bytes in [MAX_DRIVER_RESULT_BYTES-1,MAX_DRIVER_RESULT_BYTES,MAX_DRIVER_RESULT_BYTES+1] {
        let mut tokens = BTreeMap::new();
        let outcome = snapshot_value(sized_capture(bytes),&authority(),&target(),9,&mut tokens);
        if bytes <= MAX_DRIVER_RESULT_BYTES {
            assert!(outcome.is_ok());
        } else {
            assert_eq!(outcome.unwrap_err().code,"capture_bounds");
        }
        assert!(tokens.is_empty());
    }
    for count in [4096,4097] {
        let mut tokens = BTreeMap::new();
        let result = snapshot_value(sample_capture(count,0),&authority(),&target(),9,&mut tokens);
        if count == 4096 { assert_eq!(result.unwrap()["elements"].as_array().unwrap().len(),4096); }
        else { assert_eq!(result.unwrap_err().code,"capture_bounds"); assert!(tokens.is_empty()); }
    }
}

#[test]
fn malformed_last_token_publishes_no_partial_bindings_and_unicode_truncates_by_characters() {
    let mut tokens = BTreeMap::new();
    let value = json!({"elements":[{"element_token":"s0000002a:7"},{"element_token":"bad"}]});
    assert_eq!(snapshot_value(value,&authority(),&target(),9,&mut tokens).unwrap_err().code,"driver_schema_invalid");
    assert!(tokens.is_empty());
    let value = json!({"elements":[null,7,{"label":"é".repeat(1025)}]});
    let result = snapshot_value(value,&authority(),&target(),9,&mut tokens).unwrap();
    assert_eq!(result["elements"][0],json!({"role":"","label":"","frame":null}));
    assert_eq!(result["elements"][1],json!({"role":"","label":"","frame":null}));
    assert_eq!(result["elements"][2]["label"].as_str().unwrap(),"é".repeat(1024));
    assert!(tokens.is_empty());
}

#[tokio::test]
async fn read_bound_precedes_tool_error_but_direct_snapshot_preserves_error_first() {
    let mut value = sized_capture(MAX_DRIVER_RESULT_BYTES+1);
    value["isError"] = true.into();
    let direct = snapshot_value(value.clone(),&authority(),&target(),9,&mut BTreeMap::new()).unwrap_err();
    assert_eq!(direct.code,"driver_read_failed");
    let mut state = CuaState {session:Some(CuaSession::Scripted(Box::new(move |_,_| Ok(value.clone())))),
        ..Default::default()};
    let error = call_read(&mut state,"get_window_state",json!({}),&CancellationToken::new()).await.unwrap_err();
    assert_eq!(error.code,"result_bounds"); assert!(state.session.is_none());
    assert!(state.target.is_none()); assert!(state.tokens.is_empty());
}

#[test]
fn input_result_collisions_never_replace_gateway_owned_outcome_fields() {
    let request = ActionRequest::parse(&json!({"action":"type","pid":7,"window_id":11,"text":"hello"}),false).unwrap();
    let value = json!({"structuredContent":{"status":"driver-status","effect":"unverifiable","verified":false,
        "driver":"shadow","call_id":"shadow","delivery_mode":"shadow","target":"shadow","verdict":"shadow",
        "structuredContent":"shadow","detail":"retained"}});
    let (ok,result) = input_outcome(&request,&target(),"real",value.clone());
    assert!(ok); assert_eq!(result["status"],"applied"); assert_eq!(result["driver"],value);
    assert_eq!(result["call_id"],"real"); assert_eq!(result["target"],json!({"pid":7,"window_id":11}));
    assert_eq!(result["delivery_mode"],"background"); assert_eq!(result["effect"],"unverifiable");
    assert_eq!(result["verified"],false); assert_eq!(result["verdict"]["effect"],"unverifiable");
    assert_eq!(result["detail"],"retained");
}
