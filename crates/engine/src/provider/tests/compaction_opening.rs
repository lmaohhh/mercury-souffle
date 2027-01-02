// Module hook in provider/tests.rs: mod compaction_opening;
use super::*;

#[test]
fn wire_parity_final_request_gate_is_protocol_not_provider_brand_or_native_mode() {
    for protocol in [Protocol::OpenAi, Protocol::Anthropic, Protocol::Responses] {
        for kind in [ProviderKind::Auto, ProviderKind::CliProxyApi] {
            let mut provider = Provider::new(config("http://127.0.0.1:1/v1")).unwrap();
            provider.protocol = protocol;
            provider.config.kind = kind;
            // No checkpoint policy/account/network is needed for a local handoff.
            provider.configure_compaction(false, 96_000);
            let mut body = json!({"model":"fixture-model","input":[{
                "type":"message","role":"user","content":"[CONTEXT COMPACTION] alpha"
            }]});
            let mut expected = body.clone();
            if protocol == Protocol::Responses {
                expected["input"][0]["content"] =
                    json!("[CONTEXT COMPACTION] [ctx-73a7dc48] alpha");
            }
            let mut compact = None;
            let credential = RequestCredential::borrowed(String::new());
            let wire = provider
                .prepare_request_wire(
                    &mut body,
                    &mut compact,
                    Some("fixture-scope"),
                    "fixture-scope",
                    &credential,
                )
                .unwrap();
            assert_eq!(wire, &expected);
        }
    }
}

#[test]
fn wire_parity_real_responses_translation_keeps_source_and_other_payload_fields_exact() {
    let mut provider = Provider::new(config("http://127.0.0.1:1/v1")).unwrap();
    provider.protocol = Protocol::Responses;
    let source = vec![
        json!({"role":"system","content":"stable instructions"}),
        json!({"role":"user","content":format!("{}alpha", crate::provider::compaction_opening::MERCURY_SUMMARY_PREFIX)}),
        json!({"role":"assistant","content":"a settled call","reasoning_content":"unchanged local sidecar",
            "tool_calls":[{"id":"call_fixture","type":"function","function":{"name":"terminal","arguments":"{}"}}]}),
        json!({"role":"tool","tool_call_id":"call_fixture","content":"completed effect"}),
        json!({"role":"user","content":"current request stays exact"}),
    ];
    let original = source.clone();
    let mut body = provider.stream_body(&source, &[]).unwrap();
    let mut expected = body.clone();
    expected["input"][0]["content"][0]["text"] = json!(format!(
        "{}[ctx-013e2cec] alpha",
        crate::provider::compaction_opening::MERCURY_SUMMARY_PREFIX
    ));
    let mut compact = None;
    let credential = RequestCredential::borrowed(String::new());
    {
        let wire = provider
            .prepare_request_wire(
                &mut body,
                &mut compact,
                Some("fixture-scope"),
                "fixture-scope",
                &credential,
            )
            .unwrap();
        assert_eq!(wire, &expected);
    }
    assert_eq!(source, original);
    let first_wire = serde_json::to_vec(&body).unwrap();
    provider
        .prepare_request_wire(
            &mut body,
            &mut compact,
            Some("fixture-scope"),
            "fixture-scope",
            &credential,
        )
        .unwrap();
    assert_eq!(serde_json::to_vec(&body).unwrap(), first_wire);
    assert_eq!(source, original);
}
