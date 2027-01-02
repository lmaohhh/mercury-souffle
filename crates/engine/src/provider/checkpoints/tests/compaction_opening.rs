// Module hook in provider/checkpoints/tests.rs: mod compaction_opening;
// Reuse the existing pure fixture provider()/prepare()/item(), never Store/DB.
use super::*;

fn opening_body() -> Value {
    json!({"model":"fixture-model","store":false,"input":[{
        "type":"message","role":"user","content":"[CONTEXT COMPACTION] alpha"
    }]})
}

fn credential() -> RequestCredential {
    let mut credential = RequestCredential::borrowed("fixture-key".into());
    credential.grant = Some("fixture-grant".into());
    credential
}

#[test]
fn wire_parity_checkpoint_first_is_noop_and_never_stamps_unused_readable_fallback() {
    let owner = provider("fixture-key");
    let scope = owner.continuation_route().unwrap();
    let mut body = opening_body();
    body["input"].as_array_mut().unwrap().extend([
        item("fixture-checkpoint"),
        json!({"type":"message","role":"user","content":"pending active request"}),
    ]);
    let mut compact = prepare(&owner, &mut body);
    assert!(compact.as_ref().unwrap().replayed);
    let expected_body = body.clone();
    let expected_wire = compact.as_ref().unwrap().wire.clone();
    {
        let wire = owner
            .prepare_request_wire(&mut body, &mut compact, Some(&scope), &scope, &credential())
            .unwrap();
        assert_eq!(wire["input"][0]["type"], "compaction");
        assert_eq!(wire, &expected_wire);
    }
    assert_eq!(body, expected_body);
    assert_eq!(body["input"][0]["content"], "[CONTEXT COMPACTION] alpha");
}

#[test]
fn wire_parity_optional_attempt_stamps_only_selected_wire_then_eligible_fallback() {
    let owner = provider("fixture-key");
    let scope = owner.continuation_route().unwrap();
    let mut body = opening_body();
    let original = body.clone();
    let mut compact = prepare(&owner, &mut body);
    assert!(!compact.as_ref().unwrap().required());
    {
        let wire = owner
            .prepare_request_wire(&mut body, &mut compact, Some(&scope), &scope, &credential())
            .unwrap();
        assert_eq!(
            wire["input"][0]["content"],
            "[CONTEXT COMPACTION] [ctx-73a7dc48] alpha"
        );
    }
    assert_eq!(
        body, original,
        "unused readable fallback must stay untouched"
    );
    let mut changed = credential();
    changed.grant = Some("changed-grant".into());
    // Exercise the real optional-attempt invalidation boundary, not manual
    // checkpoint removal; required replay below must remain an error.
    {
        let wire = owner
            .prepare_request_wire(&mut body, &mut compact, Some(&scope), &scope, &changed)
            .unwrap();
        assert_eq!(
            wire["input"][0]["content"],
            "[CONTEXT COMPACTION] [ctx-73a7dc48] alpha"
        );
        assert!(wire.get("context_management").is_none());
    }
    assert!(compact.is_none());
}

#[test]
fn wire_parity_required_checkpoint_credential_change_keeps_refit_fence_before_stamp() {
    let owner = provider("fixture-key");
    let scope = owner.continuation_route().unwrap();
    let mut body = opening_body();
    body["input"].as_array_mut().unwrap().extend([
        item("fixture-checkpoint"),
        json!({"type":"message","role":"user","content":"pending active request"}),
    ]);
    let mut compact = prepare(&owner, &mut body);
    assert!(compact.as_ref().unwrap().required());
    let mut changed = credential();
    changed.grant = Some("changed-grant".into());
    let error = owner
        .prepare_request_wire(&mut body, &mut compact, Some(&scope), &scope, &changed)
        .unwrap_err();
    assert_eq!(
        error.downcast_ref::<RefitRequired>(),
        Some(&RefitRequired::CredentialChanged)
    );
    assert_eq!(body["input"][0]["content"], "[CONTEXT COMPACTION] alpha");
}
