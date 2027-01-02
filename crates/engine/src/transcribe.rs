//! Shared local TinyASR recognition for desktop capture and gateway voice notes.
//! Downloads are explicit UI actions; inference never fetches or repairs model files.
use anyhow::{Context, Result};
use mercury_native_speech::Recognizer;
pub use mercury_native_speech::{speech_separator, wake_command};
use std::{
    fmt,
    path::Path,
    path::PathBuf,
    sync::{Arc, Mutex},
};
use tokio_util::sync::CancellationToken;

pub mod catalog;
mod install;
pub use install::{InstallOutcome, install_language};

struct Loaded {
    asr: PathBuf,
    recognizer: Recognizer,
}

/// Each desktop or gateway speech service caches at most one loaded ASR pack.
#[derive(Clone, Default)]
pub struct Speech(Arc<Mutex<Option<Loaded>>>);

/// The selected local TinyASR pack or shared Silero VAD is not installed or could not load.
#[derive(Debug)]
pub struct ModelUnavailable;

impl fmt::Display for ModelUnavailable {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("The selected TinyASR language pack is unavailable")
    }
}

impl std::error::Error for ModelUnavailable {}

impl Speech {
    /// Recognize with the selected language. This method never downloads or repairs models.
    pub async fn transcribe(
        &self,
        data: PathBuf,
        samples: Vec<i16>,
        language: String,
        cancelled: CancellationToken,
    ) -> Result<String> {
        self.recognize(data, samples, language, cancelled).await
    }

    /// Recognize with the selected model already on this computer; never download or repair it.
    pub async fn transcribe_installed(
        &self,
        data: PathBuf,
        samples: Vec<i16>,
        language: String,
        cancelled: CancellationToken,
    ) -> Result<String> {
        self.recognize(data, samples, language, cancelled).await
    }

    async fn recognize(
        &self,
        data: PathBuf,
        samples: Vec<i16>,
        language: String,
        cancelled: CancellationToken,
    ) -> Result<String> {
        if samples.is_empty() || cancelled.is_cancelled() {
            return Ok(String::new());
        }
        let language = catalog::normalize_language_code(&language)
            .ok_or_else(|| anyhow::anyhow!("Unsupported TinyASR language code {language:?}"))?
            .to_owned();
        let (asr, vad) = install::model_paths(&data, &language)
            .filter(|(asr, vad)| {
                install::is_language_installed(&data, &language) && asr.is_file() && vad.is_file()
            })
            .ok_or_else(|| anyhow::Error::new(ModelUnavailable))?;
        let cache = self.0.clone();
        tokio::task::spawn_blocking(move || {
            if cancelled.is_cancelled() {
                return Ok(String::new());
            }
            with_active_cache(&cache, &cancelled, |cache| {
                if cache.as_ref().is_none_or(|loaded| loaded.asr != asr) {
                    let recognizer = Recognizer::load(&asr, &vad).context(ModelUnavailable)?;
                    // Reject a loadable wrong pack before it can poison the path-keyed cache.
                    let pack = catalog::pack_for_language(&language)
                        .expect("normalization returns a manifest language");
                    for routed in pack.languages {
                        recognizer
                            .validate_language(routed)
                            .context(ModelUnavailable)?;
                    }
                    *cache = Some(Loaded {
                        asr: asr.clone(),
                        recognizer,
                    });
                }
                if cancelled.is_cancelled() {
                    return Ok(String::new());
                }
                cache
                    .as_mut()
                    .expect("TinyASR model was just initialized")
                    .recognizer
                    .transcribe(&samples, &language, || cancelled.is_cancelled())
                    .context(ModelUnavailable)
            })
        })
        .await?
    }
}

fn with_active_cache<T>(
    cache: &Mutex<T>,
    cancelled: &CancellationToken,
    operation: impl FnOnce(&mut T) -> Result<String>,
) -> Result<String> {
    let mut cache = cache
        .lock()
        .map_err(|_| anyhow::anyhow!("Speech worker stopped"))?;
    // A waiter can be cancelled after admission, before the current owner releases it.
    if cancelled.is_cancelled() {
        return Ok(String::new());
    }
    operation(&mut cache)
}

#[cfg(test)]
mod lifecycle_tests;

/// Cheap on-disk readiness check for one exact TinyASR language code.
pub fn installed(data: &Path, language: &str) -> bool {
    install::is_language_installed(data, language)
}

/// All language codes whose extracted pack and shared VAD appear installed.
pub fn installed_languages(data: &Path) -> Vec<&'static str> {
    install::installed_languages(data)
}

/// Gateway voice notes on every platform use the profile's selected TinyASR language.
/// Keep the native macOS microphone locale independent. Older profiles fall back
/// through their supported voice locale, saved app language, then system language.
pub fn profile_language(data: &Path) -> String {
    saved_language(data, "voice-settings.json", "tinyasr_language")
        .or_else(|| saved_language(data, "voice-settings.json", "locale"))
        .or_else(|| saved_language(data, "appearance-preferences.json", "language"))
        .unwrap_or_else(|| {
            catalog::normalize_language_code(crate::language::Language::detect().speech_locale())
                .unwrap_or("en")
        })
        .to_owned()
}

fn saved_language(data: &Path, file: &str, key: &str) -> Option<&'static str> {
    let bytes = std::fs::read(data.join(file)).ok()?;
    let value: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    catalog::normalize_language_code(value.get(key)?.as_str()?)
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn pinned_pack_layout_is_profile_scoped_and_chinese_scripts_share_one_model() {
        let data = Path::new("profile");
        let hans = install::model_paths(data, "zh-Hans").unwrap();
        let hant = install::model_paths(data, "zh-Hant").unwrap();
        assert_eq!(hans, hant);
        assert!(hans.0.ends_with("speech-models/tinyasr/packs/zh.tzf"));
        assert!(hans.1.ends_with("speech-models/tinyasr/silero_vad.onnx"));
    }

    #[test]
    fn selected_language_is_not_reported_installed_when_any_required_file_is_missing() {
        let home = tempfile::tempdir().unwrap();
        assert!(!installed(home.path(), "en"));
        let (asr, vad) = install::model_paths(home.path(), "en").unwrap();
        fs::create_dir_all(asr.parent().unwrap()).unwrap();
        fs::write(&asr, b"TZF3 model").unwrap();
        assert!(!installed(home.path(), "en"));
        fs::write(&vad, b"onnx").unwrap();
        assert!(installed(home.path(), "en"));
        assert!(!installed(home.path(), "xx"));
    }

    #[test]
    fn gateway_language_follows_the_profile_voice_setting_and_defaults_to_english() {
        let home = tempfile::tempdir().unwrap();
        let fallback = crate::language::Language::detect().speech_locale();
        assert_eq!(
            profile_language(home.path()),
            catalog::normalize_language_code(fallback).unwrap_or("en")
        );
        std::fs::write(
            home.path().join("appearance-preferences.json"),
            r#"{"language":"en"}"#,
        )
        .unwrap();
        assert_eq!(profile_language(home.path()), "en");
        std::fs::write(
            home.path().join("appearance-preferences.json"),
            r#"{"language":"zh-Hans"}"#,
        )
        .unwrap();
        assert_eq!(profile_language(home.path()), "zh-Hans");
        std::fs::write(
            home.path().join("voice-settings.json"),
            r#"{"locale":"zh-TW"}"#,
        )
        .unwrap();
        assert_eq!(profile_language(home.path()), "zh-Hant");
        std::fs::write(
            home.path().join("voice-settings.json"),
            r#"{"locale":"fr-CA"}"#,
        )
        .unwrap();
        assert_eq!(profile_language(home.path()), "fr");
        std::fs::write(
            home.path().join("voice-settings.json"),
            r#"{"locale":"unsupported"}"#,
        )
        .unwrap();
        assert_eq!(profile_language(home.path()), "zh-Hans");
        std::fs::write(home.path().join("voice-settings.json"), r#"{"locale":""}"#).unwrap();
        assert_eq!(profile_language(home.path()), "zh-Hans");
    }

    #[test]
    fn explicit_tinyasr_language_wins_without_changing_native_macos_locale() {
        let home = tempfile::tempdir().unwrap();
        fs::write(
            home.path().join("appearance-preferences.json"),
            r#"{"language":"zh-Hans"}"#,
        )
        .unwrap();
        fs::write(
            home.path().join("voice-settings.json"),
            r#"{"locale":"en-US","tinyasr_language":"vi"}"#,
        )
        .unwrap();
        assert_eq!(profile_language(home.path()), "vi");
        let saved: serde_json::Value =
            serde_json::from_slice(&fs::read(home.path().join("voice-settings.json")).unwrap())
                .unwrap();
        assert_eq!(saved["locale"], "en-US");
        fs::write(
            home.path().join("voice-settings.json"),
            r#"{"locale":"fr-CA","tinyasr_language":"zh_TW"}"#,
        )
        .unwrap();
        assert_eq!(profile_language(home.path()), "zh-Hant");
    }

    #[test]
    fn empty_or_unsupported_explicit_selection_preserves_legacy_fallback() {
        let home = tempfile::tempdir().unwrap();
        fs::write(
            home.path().join("appearance-preferences.json"),
            r#"{"language":"zh-Hans"}"#,
        )
        .unwrap();
        for selected in ["", "unsupported"] {
            let voice = serde_json::json!({"locale":"vi-VN", "tinyasr_language":selected});
            fs::write(
                home.path().join("voice-settings.json"),
                serde_json::to_vec(&voice).unwrap(),
            )
            .unwrap();
            assert_eq!(profile_language(home.path()), "vi");
        }
        fs::write(
            home.path().join("voice-settings.json"),
            r#"{"locale":"unsupported","tinyasr_language":"unsupported"}"#,
        )
        .unwrap();
        assert_eq!(profile_language(home.path()), "zh-Hans");
        fs::write(home.path().join("voice-settings.json"), b"not JSON").unwrap();
        assert_eq!(profile_language(home.path()), "zh-Hans");
    }

    #[tokio::test]
    async fn empty_or_cancelled_recognition_never_creates_or_downloads_models() {
        let home = tempfile::tempdir().unwrap();
        let speech = Speech::default();
        assert_eq!(
            speech
                .transcribe(
                    home.path().to_owned(),
                    vec![],
                    "en".into(),
                    CancellationToken::new()
                )
                .await
                .unwrap(),
            ""
        );
        let cancelled = CancellationToken::new();
        cancelled.cancel();
        assert_eq!(
            speech
                .transcribe(
                    home.path().to_owned(),
                    vec![512; 500],
                    "en".into(),
                    cancelled
                )
                .await
                .unwrap(),
            ""
        );
        assert!(!home.path().join("speech-models").exists());
    }

    #[tokio::test]
    async fn recognition_never_downloads_a_missing_selected_language() {
        let home = tempfile::tempdir().unwrap();
        let error = Speech::default()
            .transcribe(
                home.path().to_owned(),
                vec![512; 500],
                "en".into(),
                CancellationToken::new(),
            )
            .await
            .unwrap_err();
        assert!(
            error.downcast_ref::<ModelUnavailable>().is_some(),
            "{error:#}"
        );
        assert!(!home.path().join("speech-models").exists());
    }

    #[tokio::test]
    #[ignore = "requires the pinned TinyASR pack and VAD fixture; run explicitly in CI"]
    async fn pinned_tinyasr_speech_transcribes_pcm_and_matches_a_custom_wake_phrase() -> Result<()>
    {
        let source = PathBuf::from(
            std::env::var_os("MERCURY_TEST_TINYASR_DIR")
                .context("Provision the pinned TinyASR fixture before running this test")?,
        );
        let home = tempfile::tempdir()?;
        let (asr, vad) = install::model_paths(home.path(), "en").expect("pinned en route");
        fs::create_dir_all(asr.parent().context("pack dir")?)?;
        fs::copy(source.join("en-ru-uk.tzf"), &asr)?;
        fs::copy(source.join("silero_vad.onnx"), &vad)?;
        let samples = include_bytes!("../../native-speech/tests/fixtures/1.pcm")
            .chunks_exact(2)
            .map(|sample| i16::from_le_bytes([sample[0], sample[1]]))
            .collect();
        let transcript = Speech::default()
            .transcribe(
                home.path().to_owned(),
                samples,
                "en".into(),
                CancellationToken::new(),
            )
            .await?;
        let command = wake_command("hey jerry", &transcript)
            .with_context(|| format!("expected the fixture wake phrase in {transcript:?}"))?;
        assert_eq!(
            command
                .trim_end_matches(|ch: char| !ch.is_alphanumeric())
                .to_ascii_lowercase(),
            "turn down the volume"
        );
        assert_eq!(installed_languages(home.path()), ["en", "ru", "uk"]);
        let service = Speech::default();
        let pcm = || {
            include_bytes!("../../native-speech/tests/fixtures/1.pcm")
                .chunks_exact(2)
                .map(|word| i16::from_le_bytes([word[0], word[1]]))
                .collect()
        };
        let original = service
            .transcribe(
                home.path().to_owned(),
                pcm(),
                "en".into(),
                CancellationToken::new(),
            )
            .await?;
        let other = tempfile::tempdir()?;
        let missing = service
            .transcribe(
                other.path().to_owned(),
                pcm(),
                "en".into(),
                CancellationToken::new(),
            )
            .await
            .unwrap_err();
        assert!(missing.is::<ModelUnavailable>());
        let (other_asr, other_vad) = install::model_paths(other.path(), "en").unwrap();
        fs::create_dir_all(other_asr.parent().unwrap())?;
        fs::write(&other_asr, b"TZF3 malformed but installed-looking fixture")?;
        fs::write(&other_vad, b"malformed ONNX fixture")?;
        let invalid = service
            .transcribe(
                other.path().to_owned(),
                pcm(),
                "en".into(),
                CancellationToken::new(),
            )
            .await
            .unwrap_err();
        assert!(invalid.is::<ModelUnavailable>());
        assert_eq!(
            service
                .transcribe(
                    home.path().to_owned(),
                    pcm(),
                    "en".into(),
                    CancellationToken::new()
                )
                .await?,
            original
        );
        // A loadable wrong-language pair must not replace the working cache. A
        // later explicit repair uses the same path, so retaining this pair would
        // otherwise keep recognition broken after successful Download & Apply.
        let wrong_pack = tempfile::tempdir()?;
        let (wrong_asr, wrong_vad) = install::model_paths(wrong_pack.path(), "vi").unwrap();
        fs::create_dir_all(wrong_asr.parent().unwrap())?;
        fs::copy(source.join("en-ru-uk.tzf"), &wrong_asr)?;
        fs::copy(source.join("silero_vad.onnx"), &wrong_vad)?;
        let wrong_language = service
            .transcribe(
                wrong_pack.path().to_owned(),
                pcm(),
                "vi".into(),
                CancellationToken::new(),
            )
            .await
            .unwrap_err();
        assert!(wrong_language.is::<ModelUnavailable>());
        assert!(
            format!("{wrong_language:#}").contains("does not have the language given"),
            "expected the capability rejection, got {wrong_language:#}"
        );
        {
            let cache = service.0.lock().expect("speech cache mutex");
            assert_eq!(
                cache.as_ref().expect("working English cache").asr,
                asr,
                "a loadable unsupported pack must not replace the working cache"
            );
        }
        let absent_vi = service
            .transcribe(
                home.path().to_owned(),
                pcm(),
                "vi".into(),
                CancellationToken::new(),
            )
            .await
            .unwrap_err();
        assert!(absent_vi.is::<ModelUnavailable>());
        assert!(
            !home
                .path()
                .join("speech-models/tinyasr/packs/vi.tzf")
                .exists()
        );
        Ok(())
    }
}
