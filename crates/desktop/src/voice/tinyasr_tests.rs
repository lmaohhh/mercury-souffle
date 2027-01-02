//! Authored regression proposals only. No real model payload or microphone is needed.
use super::*;
use crate::interaction_tests::isolated_ui_test;
use mercury_engine::transcribe::{InstallOutcome, catalog};

/// Header-only files exercise admission only. Never feed these to a native decoder.
pub(super) fn installed_fixture(language: &str) {
    let pack = catalog::pack_for_language(language).unwrap();
    let root = Session::default_dir()
        .unwrap()
        .join("speech-models/tinyasr");
    std::fs::create_dir_all(root.join("packs")).unwrap();
    std::fs::write(root.join("packs").join(pack.asset.file), b"TZF3fixture").unwrap();
    std::fs::write(root.join("silero_vad.onnx"), b"onnx-fixture").unwrap();
    assert!(mercury_engine::transcribe::installed(
        &Session::default_dir().unwrap(),
        language
    ));
}

fn outcome(language: &str) -> InstallOutcome {
    InstallOutcome {
        language: language.into(),
        pack_id: catalog::pack_for_language(language).unwrap().id,
        downloaded_pack: false,
        downloaded_vad: false,
    }
}

/// Reserve via the real handler, but never poll the future that can download.
fn begin_apply(app: &mut Mercury, language: &str) -> u64 {
    let _ = app.voice_update(Action::TinyAsrLanguage(language.into()));
    drop(app.voice_update(Action::ApplyLanguage));
    let (request, selected) = app.voice.installing_language.as_ref().unwrap();
    assert_eq!(selected, language);
    *request
}

#[test]
fn tinyasr_resolution_prefers_supported_explicit_then_legacy_then_application_language() {
    for (explicit, legacy, app, expected) in [
        (" VI_vn ", "fr-CA", "zh-TW", "vi"),
        ("en", "zh-TW", "zh-CN", "en"),
        ("", "zh_TW", "en", "zh-Hant"),
        ("unsupported", "fr-CA", "zh-CN", "fr"),
        ("", "unsupported", "zh-TW", "zh-Hant"),
        (" ", "", "", "en"),
    ] {
        assert_eq!(tinyasr::resolve_language(explicit, legacy, app), expected);
    }
}

#[test]
fn absent_tinyasr_field_keeps_legacy_fallback_without_rewriting_the_settings_file() {
    isolated_ui_test(|| {
        let file = Session::default_dir().unwrap().join("voice-settings.json");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let original = br#"{"locale":"zh-TW","wake_phrase":"Hey Jerry","wake_word":true}"#;
        std::fs::write(&file, original).unwrap();
        let state = State::open();
        assert!(state.preferences.tinyasr_language.is_empty());
        assert_eq!(state.preferences.locale, "zh-TW");
        assert_eq!(state.preferences.tinyasr_language(), "zh-Hant");
        assert_eq!(state.language_draft, "zh-Hant");
        assert_eq!(state.preferences.active_wake_phrase(), "Hey Jerry");
        assert!(state.preferences.wake_word);
        assert_eq!(std::fs::read(file).unwrap(), original);
    });
}

#[test]
fn pack_selection_and_save_do_not_apply_a_pack_or_change_the_native_locale() {
    isolated_ui_test(|| {
        let (mut app, _) = Mercury::new();
        State::save(|prefs| {
            prefs.locale = "fr-CA".into();
            prefs.tinyasr_language = "vi".into();
        })
        .unwrap();
        app.voice = State::open();
        let _ = app.voice_update(Action::TinyAsrLanguage("zh-TW".into()));
        assert_eq!(app.voice.language_draft, "zh-Hant");
        for ignored in [
            "",
            "Recommended",
            "────────────────────────────",
            "unsupported",
        ] {
            let _ = app.voice_update(Action::TinyAsrLanguage(ignored.into()));
            assert_eq!(app.voice.language_draft, "zh-Hant");
        }
        let _ = app.voice_update(Action::Save);
        let reopened = State::open();
        assert_eq!(reopened.preferences.tinyasr_language, "vi");
        assert_eq!(reopened.language_draft, "vi");
        assert_eq!(reopened.preferences.locale, "fr-CA");
        assert_eq!(app.voice.preferences.tinyasr_language(), "vi");
        assert!(app.voice.installing_language.is_none());
    });
}

#[test]
fn successful_apply_commits_only_the_tinyasr_field_and_preserves_custom_preferences() {
    isolated_ui_test(|| {
        let (mut app, _) = Mercury::new();
        State::save(|prefs| {
            prefs.locale = "en-US".into();
            prefs.tinyasr_language = "en".into();
            prefs.wake_phrase = "Hey Hermes".into();
            prefs.wake_phrase_explicit = true;
            prefs.voice_id = "chosen-output-voice".into();
        })
        .unwrap();
        app.voice = State::open();
        installed_fixture("vi");
        let request = begin_apply(&mut app, "vi");
        assert_eq!(State::open().preferences.tinyasr_language, "en");
        let _ = app.voice_update(Action::TinyAsrLanguage("fr".into()));
        assert_eq!(
            app.voice.language_draft, "vi",
            "an in-flight selection is frozen"
        );
        let _ = app.voice_update(Action::LanguageApplied(request, Ok(outcome("vi"))));
        let saved = State::open();
        assert_eq!(saved.preferences.tinyasr_language, "vi");
        assert_eq!(saved.preferences.locale, "en-US");
        assert_eq!(saved.preferences.wake_phrase, "Hey Hermes");
        assert!(saved.preferences.wake_phrase_explicit);
        assert_eq!(saved.preferences.active_wake_phrase(), "Hey Hermes");
        assert_eq!(saved.preferences.voice_id, "chosen-output-voice");
        assert_eq!(app.voice.preferences.tinyasr_language(), "vi");
        assert_eq!(app.voice.language_draft, "vi");
        assert!(app.voice.installing_language.is_none() && app.voice.error.is_none());
    });
}

#[test]
fn failed_mismatched_and_stale_completions_cannot_commit_or_consume_a_new_request() {
    isolated_ui_test(|| {
        let (mut app, _) = Mercury::new();
        State::save(|prefs| prefs.tinyasr_language = "en".into()).unwrap();
        app.voice = State::open();
        for completion in [Err("fixture install failed".into()), Ok(outcome("fr"))] {
            let request = begin_apply(&mut app, "vi");
            let _ = app.voice_update(Action::LanguageApplied(request, completion));
            assert!(app.voice.error.is_some());
            assert!(app.voice.installing_language.is_none());
            assert_eq!(app.voice.preferences.tinyasr_language(), "en");
            assert_eq!(State::open().preferences.tinyasr_language, "en");
            assert_eq!(app.voice.language_draft, "vi");
        }
        let old = begin_apply(&mut app, "vi");
        let _ = app.voice_update(Action::LanguageApplied(old, Err("retry".into())));
        let current = begin_apply(&mut app, "vi");
        assert_ne!(old, current);
        let _ = app.voice_update(Action::LanguageApplied(old, Ok(outcome("vi"))));
        assert_eq!(app.voice.installing_language.as_ref().unwrap().0, current);
        assert_eq!(app.voice.preferences.tinyasr_language(), "en");
        let _ = app.voice_update(Action::LanguageApplied(current, Ok(outcome("vi"))));
        let _ = app.voice_update(Action::LanguageApplied(old, Err("late error".into())));
        assert_eq!(app.voice.preferences.tinyasr_language(), "vi");
        assert!(app.voice.error.is_none());
    });
}

#[test]
fn settings_save_failure_after_install_keeps_the_previous_applied_language() {
    isolated_ui_test(|| {
        let (mut app, _) = Mercury::new();
        State::save(|prefs| {
            prefs.locale = "en-US".into();
            prefs.tinyasr_language = "en".into();
        })
        .unwrap();
        app.voice = State::open();
        let request = begin_apply(&mut app, "vi");
        let file = Session::default_dir().unwrap().join("voice-settings.json");
        std::fs::write(&file, b"{fixture-invalid-json").unwrap();
        let _ = app.voice_update(Action::LanguageApplied(request, Ok(outcome("vi"))));
        assert!(app.voice.error.is_some() && app.voice.installing_language.is_none());
        assert_eq!(app.voice.preferences.tinyasr_language(), "en");
        assert_eq!(app.voice.preferences.locale, "en-US");
        assert_eq!(app.voice.language_draft, "vi");
        assert_eq!(std::fs::read(file).unwrap(), b"{fixture-invalid-json");
    });
}

#[test]
fn tinyasr_settings_render_even_when_microphone_capture_is_unavailable() {
    isolated_ui_test(|| {
        let (mut app, _) = Mercury::new();
        app.voice.dictation_check = || Some("fixture microphone unavailable");
        app.voice.language_draft = "vi".into();
        app.voice.preferences.tinyasr_language = "en".into();
        let labels = crate::interaction_tests::element_texts(view(&app));
        assert!(
            labels
                .iter()
                .any(|text| text == "fixture microphone unavailable")
        );
        assert!(labels.iter().any(|text| text == "TinyASR language"));
        assert!(labels.iter().any(|text| text == "Download & Apply"));
        assert!(
            labels
                .iter()
                .any(|text| text == "Selected: vi (not installed) · Applied: en")
        );
        let title = if cfg!(target_os = "macos") {
            "Gateway voice notes (TinyASR)"
        } else {
            "Dictation & gateway voice notes (TinyASR)"
        };
        assert!(labels.iter().any(|text| text == title));
    });
}

#[test]
fn raw_preferences_retain_unassigned_legacy_fallback_when_migration_is_called_explicitly() {
    for phrase in [
        "Hey Hermes",
        "Hey Mercury",
        "你好水星",
        "Hey Jerry",
        "早安水星",
    ] {
        let value = serde_json::json!({
            "tinyasr_language":"vi", "locale":"en-US",
            "wake_phrase":phrase, "wake_phrase_explicit":true,
        });
        // Raw serde does not run State::open migration or infer a language.
        let mut prefs: Preferences = serde_json::from_value(value).unwrap();
        assert_eq!(prefs.wake_phrase_overrides.get("vi"), None);
        migrate_automatic_wake_phrase(&mut prefs);
        assert_eq!(prefs.active_wake_phrase(), phrase);
        prefs.tinyasr_language = "zh-Hant".into();
        assert_eq!(prefs.active_wake_phrase(), phrase);
    }
    let mut automatic: Preferences = serde_json::from_str(
        r#"{"wake_phrase":"Hey Mercury","tinyasr_language":"vi","locale":"vi-VN"}"#,
    )
    .unwrap();
    migrate_automatic_wake_phrase(&mut automatic);
    assert!(automatic.automatic_wake_phrase());
    assert_eq!(automatic.active_wake_phrase(), "Hey Sâu Phé");
}

#[test]
fn native_cumulative_wake_matching_honors_custom_phrases_and_word_boundaries() {
    for (phrase, text, expected) in [
        ("Hey Souffle", "earlier words; Hi Souffle!", true),
        ("Hey Jerry", "earlier words; Hey Jerry!", true),
        ("Hey Jerry", "earlier words; Hey Souffle!", false),
        ("Hey Jerry", "Hey Jerryfish", false),
        ("Hey Sâu Phé", "earlier words; HEY SÂU PHÉ!", true),
        ("早安水星", "嗯，早安 水星打开笔记", true),
        (" ", "anything", false),
    ] {
        assert_eq!(wake_phrase(phrase, text), expected, "{phrase}: {text}");
    }
}

#[cfg(not(target_os = "macos"))]
#[test]
fn no_pack_or_missing_vad_refuses_dictation_conversation_and_wake_before_microphone_open() {
    isolated_ui_test(|| {
        let (mut app, _) = Mercury::new();
        app.voice.microphone = recorder::SILENT_MICROPHONE;
        app.voice.dictation_check = || None;
        app.voice.preferences.locale = "en-US".into();
        app.voice.preferences.tinyasr_language = "vi".into();
        app.voice.language_draft = "zh-Hant".into();
        app.voice.voices = vec![Voice {
            id: "fixture".into(),
            name: "Fixture".into(),
            locale: "en-US".into(),
        }];
        let data = Session::default_dir().unwrap();
        let root = data.join("speech-models/tinyasr");
        for pack_only in [false, true] {
            if pack_only {
                let pack = catalog::pack_for_language("vi").unwrap();
                std::fs::create_dir_all(root.join("packs")).unwrap();
                std::fs::write(root.join("packs").join(pack.asset.file), b"TZF3fixture").unwrap();
            }
            assert!(!mercury_engine::transcribe::installed(&data, "vi"));
            for action in [Action::Record, Action::Conversation(true)] {
                let _ = app.voice_update(action);
                assert!(
                    app.voice
                        .error
                        .as_deref()
                        .unwrap()
                        .contains("not installed")
                );
                assert!(
                    app.voice.input.is_none() && !app.voice.recording && !app.voice.conversation
                );
            }
            State::save(|prefs| prefs.wake_word = true).unwrap();
            app.voice.preferences.wake_word = true;
            let _ = app.voice_update(Action::WakeArm);
            assert!(!app.voice.preferences.wake_word && !State::open().preferences.wake_word);
            assert!(!app.voice.wake_listening && app.voice.input.is_none());
            assert!(
                app.voice
                    .wake_failure
                    .as_deref()
                    .unwrap()
                    .contains("not installed")
            );
        }
        installed_fixture("vi");
        let _ = app.voice_update(Action::Record);
        assert!(app.voice.recording && app.voice.input.is_some());
        assert_eq!(app.voice.preferences.active_wake_phrase(), "Hey Sâu Phé");
        let epoch = app.voice.epoch;
        let _ = app.voice_update(Action::CancelRecord);
        let _ = app.voice_update(Action::Signal(
            epoch,
            Signal::Transcript("stale words".into(), true),
        ));
        assert!(app.voice.input.is_none() && !app.voice.recording);
        assert!(app.composer.text().trim().is_empty());
        assert_eq!(
            app.voice.language_draft, "zh-Hant",
            "draft pack is not silently applied"
        );
    });
}

#[test]
fn apply_admission_is_shared_with_the_button_and_native_macos_capture_stays_independent() {
    let mut state = State::default();
    assert!(state.can_apply_language());
    state.authorizing = true;
    assert_eq!(state.can_apply_language(), cfg!(target_os = "macos"));
    state.installing_language = Some((17, "vi".into()));
    assert!(!state.can_apply_language());
    state.preferences.wake_word = true;
    state.authorizing = false;
    assert_eq!(
        state.wake_is_blocked(false, std::time::Instant::now()),
        !cfg!(target_os = "macos")
    );
}

#[cfg(target_os = "macos")]
#[test]
fn gateway_apply_does_not_replace_apple_speech_locale_or_its_wake_default() {
    isolated_ui_test(|| {
        let (mut app, _) = Mercury::new();
        app.voice.preferences.locale = "en-US".into();
        app.voice.preferences.tinyasr_language = "vi".into();
        assert_eq!(app.voice.preferences.speech_locale(), "en-US");
        assert_eq!(app.voice.preferences.active_wake_phrase(), "Hey Souffle");
        let _ = app.voice_update(Action::Language("vi-VN".into()));
        assert_eq!(app.voice.preferences.speech_locale(), "vi-VN");
        assert_eq!(app.voice.preferences.active_wake_phrase(), "Hey Sâu Phé");
        assert_eq!(app.voice.preferences.tinyasr_language(), "vi");
    });
}

#[test]
fn desktop_applied_resolution_matches_the_gateway_profile_contract_for_saved_ui_languages() {
    isolated_ui_test(|| {
        let data = Session::default_dir().unwrap();
        std::fs::create_dir_all(&data).unwrap();
        for (tinyasr, locale, app_language, active, expected) in [
            (
                "vi-VN",
                "en-US",
                "zh-Hant",
                crate::i18n::Language::Traditional,
                "vi",
            ),
            (
                "unsupported",
                "zh-TW",
                "en",
                crate::i18n::Language::English,
                "zh-Hant",
            ),
            (
                "",
                "unsupported",
                "zh-Hans",
                crate::i18n::Language::Simplified,
                "zh-Hans",
            ),
            (" ", "", "en", crate::i18n::Language::English, "en"),
        ] {
            State::save(|prefs| {
                prefs.tinyasr_language = tinyasr.into();
                prefs.locale = locale.into();
            })
            .unwrap();
            std::fs::write(
                data.join("appearance-preferences.json"),
                serde_json::to_vec(&serde_json::json!({"language":app_language})).unwrap(),
            )
            .unwrap();
            crate::i18n::activate(Some(active));
            assert_eq!(State::open().preferences.tinyasr_language(), expected);
            assert_eq!(
                mercury_engine::transcribe::profile_language(&data),
                expected
            );
        }
    });
}

/// Change the actual wake language through its real update boundary. Install
/// tasks are deliberately not polled; completion fixtures exercise settings only.
fn switch_wake_language(app: &mut Mercury, language: &str) {
    #[cfg(not(target_os = "macos"))]
    {
        let request = begin_apply(app, language);
        let _ = app.voice_update(Action::LanguageApplied(request, Ok(outcome(language))));
    }
    #[cfg(target_os = "macos")]
    {
        let _ = app.voice_update(Action::Language(language.into()));
        let _ = app.voice_update(Action::Save);
    }
    assert_eq!(app.voice.preferences.wake_language(), Some(language));
}

#[test]
fn all_94_codes_round_trip_distinct_overrides_and_empty_selects_each_authored_default() {
    let mut prefs = Preferences::default();
    for code in catalog::PACKS.iter().flat_map(|pack| pack.languages) {
        prefs
            .wake_phrase_overrides
            .set(code, &format!("Wake {code}"))
            .unwrap();
    }
    let bytes = serde_json::to_vec(&prefs).unwrap();
    let mut reopened: Preferences = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["wake_phrase_overrides"]
            .as_object()
            .unwrap()
            .len(),
        94
    );
    for code in catalog::PACKS.iter().flat_map(|pack| pack.languages) {
        reopened.tinyasr_language = (*code).into();
        reopened.locale = (*code).into();
        assert_eq!(reopened.wake_language(), Some(*code));
        assert_eq!(reopened.active_wake_phrase(), format!("Wake {code}"));
        reopened.wake_phrase_overrides.set(code, " ").unwrap();
        assert_eq!(
            reopened.active_wake_phrase(),
            wake_phrases::default_phrase(code)
        );
        assert_eq!(reopened.wake_phrase_overrides.get(code), Some(""));
    }
}

#[test]
fn bounded_override_schema_rejects_oversize_unknown_and_normalized_duplicate_entries() {
    for json in [
        r#"{"wake_phrase_overrides":{"unsupported":"Wake"}}"#.to_owned(),
        r#"{"wake_phrase_overrides":{"vi":"!"}}"#.to_owned(),
        r#"{"wake_phrase_overrides":{"zh-TW":"Wake one","zh-Hant":"Wake two"}}"#.to_owned(),
        r#"{"wake_phrase_overrides":{"en":"Wake one","en":"Wake two"}}"#.to_owned(),
        serde_json::json!({"wake_phrase_overrides":{"en":"a".repeat(129)}}).to_string(),
        format!(
            "{{\"wake_phrase_overrides\":{{{}}}}}",
            std::iter::repeat_n("\"en\":\"Wake\"", 95)
                .collect::<Vec<_>>()
                .join(",")
        ),
    ] {
        assert!(
            serde_json::from_str::<Preferences>(&json).is_err(),
            "{json}"
        );
    }
    let mut prefs = Preferences::default();
    prefs
        .wake_phrase_overrides
        .set(" VI_vn ", &"a".repeat(128))
        .unwrap();
    assert_eq!(prefs.wake_phrase_overrides.get("vi").unwrap().len(), 128);
    assert!(
        prefs
            .wake_phrase_overrides
            .set("en", &"â".repeat(65))
            .is_err()
    );
}

#[test]
fn switching_saving_reopening_and_clearing_keep_language_overrides_separate() {
    isolated_ui_test(|| {
        let (mut app, _) = Mercury::new();
        switch_wake_language(&mut app, "en");
        let _ = app.voice_update(Action::WakePhrase("  English custom  ".into()));
        let _ = app.voice_update(Action::Save);
        switch_wake_language(&mut app, "vi");
        assert_eq!(app.voice.preferences.active_wake_phrase(), "Hey Sâu Phé");
        assert_eq!(app.voice.wake_phrase_text(), "");
        let _ = app.voice_update(Action::WakePhrase("  Vietnamese custom  ".into()));
        let _ = app.voice_update(Action::Save);
        app.voice = State::open();
        assert_eq!(
            app.voice.preferences.active_wake_phrase(),
            "Vietnamese custom"
        );
        switch_wake_language(&mut app, "en");
        assert_eq!(app.voice.preferences.active_wake_phrase(), "English custom");
        assert_eq!(app.voice.wake_phrase_text(), "English custom");
        let _ = app.voice_update(Action::WakePhrase(" ".into()));
        let _ = app.voice_update(Action::Save);
        app.voice = State::open();
        assert_eq!(app.voice.preferences.active_wake_phrase(), "Hey Souffle");
        assert_eq!(
            app.voice.preferences.wake_phrase_overrides.get("en"),
            Some("")
        );
        switch_wake_language(&mut app, "vi");
        assert_eq!(
            app.voice.preferences.active_wake_phrase(),
            "Vietnamese custom"
        );
        assert_eq!(
            app.voice.preferences.wake_phrase_overrides.get("en"),
            Some("")
        );
    });
}

#[test]
fn scoped_gestures_and_unsaved_edits_remain_bound_when_wake_language_switches() {
    isolated_ui_test(|| {
        let (mut app, _) = Mercury::new();
        switch_wake_language(&mut app, "en");
        let _ = app.voice_update(Action::WakePhrase("unsaved English".into()));
        switch_wake_language(&mut app, "vi");
        let _ = app.voice_update(Action::WakePhrase("unsaved Vietnamese".into()));
        // A queued English editor event/save arrives after the switch.
        let _ = app.voice_update(Action::WakePhraseFor("en".into(), "late English".into()));
        assert_eq!(app.voice.wake_phrase_text(), "unsaved Vietnamese");
        let _ = app.voice_update(Action::SaveWakePhrase("en".into()));
        assert_eq!(app.voice.wake_phrase_text(), "unsaved Vietnamese");
        assert_eq!(
            app.voice.preferences.wake_phrase_overrides.get("en"),
            Some("late English")
        );
        assert_eq!(app.voice.preferences.wake_phrase_overrides.get("vi"), None);
        let _ = app.voice_update(Action::Save);
        app.voice = State::open();
        assert_eq!(
            app.voice.preferences.active_wake_phrase(),
            "unsaved Vietnamese"
        );
        switch_wake_language(&mut app, "en");
        assert_eq!(app.voice.preferences.active_wake_phrase(), "late English");
    });
}

#[test]
fn state_open_preserves_explicit_legacy_data_without_guessing_a_language_and_clear_is_scoped() {
    isolated_ui_test(|| {
        let file = Session::default_dir().unwrap().join("voice-settings.json");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let original = br#"{"locale":"en-US","tinyasr_language":"en","wake_phrase":"Hey Hermes","wake_phrase_explicit":true}"#;
        std::fs::write(&file, original).unwrap();
        let (mut app, _) = Mercury::new();
        app.voice = State::open();
        assert_eq!(app.voice.preferences.wake_phrase, "Hey Hermes");
        assert!(app.voice.preferences.wake_phrase_explicit);
        assert_eq!(app.voice.preferences.wake_phrase_overrides.get("en"), None);
        assert_eq!(std::fs::read(&file).unwrap(), original);
        let _ = app.voice_update(Action::Save);
        assert_eq!(
            State::open().preferences.wake_phrase_overrides.get("en"),
            None,
            "Save without an edit cannot silently assign legacy data"
        );
        switch_wake_language(&mut app, "vi");
        assert_eq!(
            app.voice.preferences.active_wake_phrase(),
            "Hey Hermes",
            "unassigned legacy fallback is preserved and visibly disclosed"
        );
        assert_eq!(app.voice.preferences.wake_phrase_overrides.get("vi"), None);
        let _ = app.voice_update(Action::WakePhrase(" ".into()));
        let _ = app.voice_update(Action::Save);
        app.voice = State::open();
        assert_eq!(app.voice.preferences.active_wake_phrase(), "Hey Sâu Phé");
        assert_eq!(app.voice.preferences.wake_phrase, "Hey Hermes");
        assert!(app.voice.preferences.wake_phrase_explicit);
        assert_eq!(
            app.voice.preferences.wake_phrase_overrides.get("vi"),
            Some("")
        );
        switch_wake_language(&mut app, "en");
        assert_eq!(app.voice.preferences.active_wake_phrase(), "Hey Hermes");
        // Assign only after an explicit per-language UI edit, not during migration.
        let _ = app.voice_update(Action::WakePhraseFor("en".into(), "Hey Hermes".into()));
        let _ = app.voice_update(Action::SaveWakePhrase("en".into()));
        assert_eq!(
            State::open().preferences.wake_phrase_overrides.get("en"),
            Some("Hey Hermes")
        );
    });
}

#[test]
fn state_open_migrates_only_automatic_legacy_sentinels_while_raw_preferences_do_not() {
    isolated_ui_test(|| {
        let file = Session::default_dir().unwrap().join("voice-settings.json");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        for (phrase, explicit, expected) in [
            ("Hey Mercury", false, "Hey Sâu Phé"),
            ("Hey Hermes", false, "Hey Sâu Phé"),
            ("你好水星", false, "Hey Sâu Phé"),
            ("Hey Mercury", true, "Hey Mercury"),
            ("Hey Hermes", true, "Hey Hermes"),
            ("你好水星", true, "你好水星"),
            ("Old custom", false, "Old custom"),
        ] {
            let bytes = serde_json::to_vec(&serde_json::json!({"locale":"vi-VN","tinyasr_language":"vi","wake_phrase":phrase,"wake_phrase_explicit":explicit})).unwrap();
            let raw: Preferences = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(
                raw.wake_phrase, phrase,
                "raw serde is not the persisted State migration"
            );
            std::fs::write(&file, &bytes).unwrap();
            let state = State::open();
            assert_eq!(state.preferences.active_wake_phrase(), expected);
            assert_eq!(state.preferences.wake_phrase_overrides.get("vi"), None);
            assert_eq!(
                std::fs::read(&file).unwrap(),
                bytes,
                "State::open does not rewrite historical data"
            );
        }
    });
}

#[test]
fn another_window_language_entry_survives_a_scoped_save_and_failed_save_keeps_edits() {
    isolated_ui_test(|| {
        let (mut app, _) = Mercury::new();
        switch_wake_language(&mut app, "en");
        let _ = app.voice_update(Action::WakePhrase("English custom".into()));
        State::save(|saved| {
            saved
                .wake_phrase_overrides
                .set("vi", "other window Vietnamese")
                .unwrap()
        })
        .unwrap();
        let _ = app.voice_update(Action::Save);
        let saved = State::open();
        assert_eq!(
            saved.preferences.wake_phrase_overrides.get("vi"),
            Some("other window Vietnamese")
        );
        assert_eq!(
            saved.preferences.wake_phrase_overrides.get("en"),
            Some("English custom")
        );
        let file = Session::default_dir().unwrap().join("voice-settings.json");
        let _ = app.voice_update(Action::WakePhrase("retry English".into()));
        std::fs::write(&file, b"{invalid fixture").unwrap();
        let _ = app.voice_update(Action::Save);
        assert!(app.voice.error.is_some());
        assert_eq!(app.voice.wake_phrase_text(), "retry English");
        assert_eq!(app.voice.preferences.active_wake_phrase(), "English custom");
        assert_eq!(std::fs::read(&file).unwrap(), b"{invalid fixture");
    });
}

#[cfg(not(target_os = "macos"))]
#[test]
fn picker_selection_failure_and_save_never_move_the_applied_wake_key() {
    isolated_ui_test(|| {
        let (mut app, _) = Mercury::new();
        switch_wake_language(&mut app, "en");
        let _ = app.voice_update(Action::WakePhrase("English custom".into()));
        let _ = app.voice_update(Action::Save);
        let _ = app.voice_update(Action::TinyAsrLanguage("vi".into()));
        assert_eq!(app.voice.preferences.wake_language(), Some("en"));
        assert_eq!(app.voice.wake_phrase_text(), "English custom");
        let _ = app.voice_update(Action::Save);
        let failed = begin_apply(&mut app, "vi");
        let _ = app.voice_update(Action::LanguageApplied(
            failed,
            Err("fixture failure".into()),
        ));
        assert_eq!(app.voice.preferences.wake_language(), Some("en"));
        assert_eq!(State::open().preferences.tinyasr_language, "en");
        switch_wake_language(&mut app, "vi");
        assert_eq!(app.voice.preferences.active_wake_phrase(), "Hey Sâu Phé");
        assert_eq!(app.voice.wake_phrase_text(), "");
    });
}

#[cfg(target_os = "macos")]
#[test]
fn mac_wake_overrides_follow_native_locale_not_gateway_pack_and_unknown_locale_is_unassigned() {
    isolated_ui_test(|| {
        let (mut app, _) = Mercury::new();
        switch_wake_language(&mut app, "en");
        let _ = app.voice_update(Action::WakePhrase("English custom".into()));
        let _ = app.voice_update(Action::Save);
        let request = begin_apply(&mut app, "vi");
        let _ = app.voice_update(Action::LanguageApplied(request, Ok(outcome("vi"))));
        assert_eq!(app.voice.preferences.wake_language(), Some("en"));
        assert_eq!(app.voice.preferences.active_wake_phrase(), "English custom");
        switch_wake_language(&mut app, "vi");
        assert_eq!(app.voice.preferences.active_wake_phrase(), "Hey Sâu Phé");
        let _ = app.voice_update(Action::Language("unsupported-native-locale".into()));
        assert_eq!(app.voice.preferences.wake_language(), None);
        let _ = app.voice_update(Action::WakePhrase("cannot assign".into()));
        let _ = app.voice_update(Action::Save);
        assert_eq!(
            app.voice.preferences.wake_phrase_overrides.get("en"),
            Some("English custom")
        );
        assert_eq!(app.voice.preferences.wake_phrase_overrides.get("vi"), None);
    });
}

#[test]
fn persisted_state_rejects_invalid_override_maps_without_rewriting_legacy_data() {
    isolated_ui_test(|| {
        let file = Session::default_dir().unwrap().join("voice-settings.json");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let bytes = br#"{"wake_phrase":"Hey Hermes","wake_phrase_explicit":true,"wake_phrase_overrides":{"unsupported":"Wake"}}"#;
        std::fs::write(&file, bytes).unwrap();
        let state = State::open();
        assert_eq!(
            state.error.as_deref(),
            Some("Saved voice settings could not be read.")
        );
        assert_eq!(std::fs::read(&file).unwrap(), bytes);
        assert_eq!(state.preferences.wake_phrase_overrides.get("en"), None);
    });
}
