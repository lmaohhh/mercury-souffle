//! Decode the on-disk layout and Color contracts, not just Rust constructor defaults.
use super::*;

#[test]
fn reading_color_defaults_to_clay_without_replacing_explicit_presets_or_custom_hex() {
    assert_eq!(
        saved_accent("", None, true),
        Accent::Custom(rgb(0xd9, 0x77, 0x57))
    );
    assert_eq!(saved_accent("", None, false), Accent::Blue);
    for reading in [false, true] {
        for choice in ACCENTS {
            assert_eq!(saved_accent(choice.id(), None, reading), choice);
        }
        assert_eq!(
            saved_accent("custom", Some("#123456"), reading),
            Accent::Custom(rgb(0x12, 0x34, 0x56))
        );
    }
}

#[test]
fn reading_is_the_default_only_without_a_saved_layout_or_artwork() {
    let empty = Choices::default();
    assert!(empty.reading && !empty.classic);
    for source in [
        "{}",
        r#"{"accent":"green"}"#,
        r#"{"background":"espresso"}"#,
    ] {
        let saved: Choices = serde_json::from_str(source).unwrap();
        assert!(
            saved.reading && !saved.classic,
            "no layout selection in {source}"
        );
    }
    for (source, classic, reading) in [
        (r#"{"classic":false}"#, false, false),
        (r#"{"classic":true}"#, true, false),
        (r#"{"reading":false}"#, false, false),
        (r#"{"reading":true}"#, false, true),
        (r#"{"artwork":"forest"}"#, false, false),
        (
            r#"{"classic":false,"reading":false,"artwork":"ascend"}"#,
            false,
            false,
        ),
        (
            r#"{"classic":false,"reading":true,"artwork":"forest"}"#,
            false,
            true,
        ),
    ] {
        let saved: Choices = serde_json::from_str(source).unwrap();
        assert_eq!(
            (saved.classic, saved.reading),
            (classic, reading),
            "{source}"
        );
        let encoded = serde_json::to_vec(&saved).unwrap();
        let reopened: Choices = serde_json::from_slice(&encoded).unwrap();
        assert_eq!((reopened.classic, reopened.reading), (classic, reading));
        assert_eq!(reopened.artwork, saved.artwork);
    }
}

#[test]
fn loading_missing_partial_and_saved_layouts_does_not_rewrite_preferences() {
    crate::interaction_tests::isolated_ui_test(|| {
        let root = tempfile::tempdir().unwrap();
        assert!(load_choices(root.path()).reading);
        assert!(!choices_path(root.path()).exists());
        for source in [
            "{}",
            r#"{"accent":"pink"}"#,
            r#"{"classic":false}"#,
            r#"{"classic":true}"#,
            r#"{"reading":true}"#,
            r#"{"artwork":"forest"}"#,
        ] {
            std::fs::write(choices_path(root.path()), source).unwrap();
            let saved = load_choices(root.path());
            if saved.reading {
                assert!(shell_artwork(root.path(), &saved).is_none());
            }
            assert_eq!(
                std::fs::read_to_string(choices_path(root.path())).unwrap(),
                source
            );
        }
    });
}

#[test]
fn reading_color_round_trips_through_the_real_preferences_without_becoming_a_saved_default() {
    crate::interaction_tests::isolated_ui_test(|| {
        let root = tempfile::tempdir().unwrap();
        let defaults = load_choices(root.path());
        assert!(defaults.reading);
        assert_eq!(accent().fill(), rgb(0xd9, 0x77, 0x57));
        assert!(
            !choices_path(root.path()).exists(),
            "resolving a default is read-only"
        );
        choose(
            root.path(),
            Choice {
                background: Some(Ground::Espresso),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(
            load_choices(root.path()).accent.is_empty(),
            "saving another setting must not pin the fallback Color"
        );
        for color in [Accent::Green, Accent::Custom(rgb(0x12, 0x34, 0x56))] {
            choose(
                root.path(),
                Choice {
                    accent: Some(color),
                    ..Default::default()
                },
            )
            .unwrap();
            for reading in [false, true] {
                choose(
                    root.path(),
                    Choice {
                        classic: Some(false),
                        reading: Some(reading),
                        ..Default::default()
                    },
                )
                .unwrap();
                let saved = load_choices(root.path());
                assert_eq!(accent(), color);
                assert_eq!(saved.reading, reading);
                assert_eq!(chosen_ground(), Ground::Espresso);
            }
        }
    });
}
