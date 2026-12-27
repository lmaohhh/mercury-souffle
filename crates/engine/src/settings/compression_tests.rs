use super::{CompressionSettings, ProfileSettings};
use serde_json::json;
use std::fs;

#[test]
fn existing_profiles_get_local_defaults_without_changing_native_opt_in() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("agent-settings.json");
    let legacy = r#"{"subscription_compaction":true,"max_turns":20}"#;
    fs::write(&path, legacy).unwrap();

    let settings = ProfileSettings::load(dir.path()).unwrap();
    assert!(settings.subscription_compaction);
    assert_eq!(settings.max_turns, 20);
    assert_eq!(fs::read_to_string(path).unwrap(), legacy);
    let fresh = ProfileSettings::default();
    assert!(!fresh.subscription_compaction);
    assert_eq!(settings.compression, fresh.compression);
    assert_eq!(
        json!(settings)["compression"],
        json!({
            "enabled": true,
            "prepare_ahead": true,
            "lean_tail": true,
            "idle_compact_after_seconds": 0,
            "rolling_summary": false
        })
    );
}

#[test]
fn partial_settings_and_dotted_edits_preserve_explicit_choices() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let changes = json!({"compression": {"prepare_ahead": false}});
    let initial = ProfileSettings::update(root, changes.as_object().unwrap()).unwrap();
    assert_eq!(
        initial.compression,
        CompressionSettings {
            enabled: true,
            prepare_ahead: false,
            lean_tail: true,
            idle_compact_after_seconds: 0,
            rolling_summary: false,
        }
    );

    ProfileSettings::update_dotted(root, "compression.idle_compact_after_seconds", json!(60))
        .unwrap();
    ProfileSettings::update_dotted(root, "compression.lean_tail", json!(false)).unwrap();
    ProfileSettings::update_dotted(root, "compression.rolling_summary", json!(true)).unwrap();
    let saved = ProfileSettings::load(root).unwrap();
    assert!(!saved.subscription_compaction);
    assert_eq!(
        json!(saved)["compression"],
        json!({
            "enabled": true,
            "prepare_ahead": false,
            "lean_tail": false,
            "idle_compact_after_seconds": 60,
            "rolling_summary": true
        })
    );
    let native =
        ProfileSettings::update_dotted(root, "subscription_compaction", json!(true)).unwrap();
    assert!(native.subscription_compaction);
    assert_eq!(native.compression, saved.compression);
}

#[test]
fn disabling_compression_round_trips_without_switching_preparation_or_subscription() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let changes = json!({"compression": {"enabled": false}, "subscription_compaction": true});
    let disabled = ProfileSettings::update(root, changes.as_object().unwrap()).unwrap();
    assert!(!disabled.compression.enabled);
    assert!(disabled.compression.prepare_ahead);
    assert!(disabled.subscription_compaction);
    assert_eq!(ProfileSettings::load(root).unwrap(), disabled);
    let encoded = serde_json::to_value(&disabled).unwrap();
    assert_eq!(encoded["compression"]["enabled"], json!(false));
    assert_eq!(
        serde_json::from_value::<ProfileSettings>(encoded).unwrap(),
        disabled
    );

    ProfileSettings::update_dotted(root, "compression.prepare_ahead", json!(false)).unwrap();
    assert!(!ProfileSettings::load(root).unwrap().compression.enabled);
    ProfileSettings::update_dotted(root, "compression.enabled", json!(true)).unwrap();
    let restored = ProfileSettings::load(root).unwrap();
    assert!(restored.compression.enabled);
    assert!(!restored.compression.prepare_ahead);
    assert!(restored.subscription_compaction);
}

#[test]
fn invalid_updates_leave_the_last_valid_profile_untouched() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let prior =
        ProfileSettings::update_dotted(root, "compression.prepare_ahead", json!(false)).unwrap();
    for (key, bad) in [
        ("compression.idle_compact_after_seconds", json!(-1)),
        ("compression.enabled", json!("false")),
        ("compression.lean_tail", json!("false")),
        ("compression.rolling_summary", json!(1)),
        ("compression.prepare_ahead", json!(null)),
        ("compression.turn_limit", json!(100)),
    ] {
        assert!(
            ProfileSettings::update_dotted(root, key, bad).is_err(),
            "{key}"
        );
    }
    let typo = json!({"compression": {"prepare_ahed": true}});
    assert!(ProfileSettings::update(root, typo.as_object().unwrap()).is_err());
    let invalid = json!({"approval_timeout": 0, "compression": {"prepare_ahead": true}});
    assert!(ProfileSettings::update(root, invalid.as_object().unwrap()).is_err());
    assert_eq!(ProfileSettings::load(root).unwrap(), prior);
}
