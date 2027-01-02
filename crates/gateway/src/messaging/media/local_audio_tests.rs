//! All-platform LocalAudio regressions. These tests do not open a gateway database.
use super::*;
use anyhow::Context;
use mercury_engine::transcribe::wake_command;
use std::fs;

fn pcm_wav(pcm: &[u8]) -> Vec<u8> {
    let length = u32::try_from(pcm.len()).unwrap();
    let mut wav = b"RIFF".to_vec();
    wav.extend((36 + length).to_le_bytes());
    wav.extend(b"WAVEfmt ");
    wav.extend(16u32.to_le_bytes());
    wav.extend(1u16.to_le_bytes());
    wav.extend(1u16.to_le_bytes());
    wav.extend(16_000u32.to_le_bytes());
    wav.extend(32_000u32.to_le_bytes());
    wav.extend(2u16.to_le_bytes());
    wav.extend(16u16.to_le_bytes());
    wav.extend(b"data");
    wav.extend(length.to_le_bytes());
    wav.extend(pcm);
    wav
}

#[tokio::test]
async fn absent_selected_pack_is_unsupported_without_creating_model_files() {
    let home = tempfile::tempdir().unwrap();
    let settings = br#"{"locale":"en-US","tinyasr_language":"vi"}"#;
    fs::write(home.path().join("voice-settings.json"), settings).unwrap();
    let recording = pcm_wav(&512i16.to_le_bytes());
    assert_eq!(
        LocalAudio::default()
            .transcribe(home.path(), &recording)
            .await,
        Err(GatewayError::Unsupported)
    );
    assert!(!home.path().join("speech-models").exists());
    assert_eq!(
        fs::read(home.path().join("voice-settings.json")).unwrap(),
        settings
    );
}

#[tokio::test]
async fn invalid_voice_note_is_rejected_before_model_access() {
    let home = tempfile::tempdir().unwrap();
    assert_eq!(
        LocalAudio::default()
            .transcribe(home.path(), b"not a WAV")
            .await,
        Err(GatewayError::Invalid)
    );
    assert!(!home.path().join("speech-models").exists());
}

#[tokio::test]
#[ignore = "requires the pinned TinyASR pack and VAD fixture; run explicitly in CI"]
async fn pinned_tinyasr_gateway_honors_profile_selection_without_other_pack_fallback()
-> anyhow::Result<()> {
    let source = PathBuf::from(
        std::env::var_os("MERCURY_TEST_TINYASR_DIR")
            .context("Provision the pinned TinyASR fixture before running this test")?,
    );
    let home = tempfile::tempdir()?;
    let models = home.path().join("speech-models/tinyasr");
    fs::create_dir_all(models.join("packs"))?;
    fs::copy(
        source.join("en-ru-uk.tzf"),
        models.join("packs/en-ru-uk.tzf"),
    )?;
    fs::copy(
        source.join("silero_vad.onnx"),
        models.join("silero_vad.onnx"),
    )?;
    let settings = home.path().join("voice-settings.json");
    fs::write(&settings, br#"{"locale":"en-US","tinyasr_language":"vi"}"#)?;
    let recording = pcm_wav(include_bytes!(
        "../../../../native-speech/tests/fixtures/1.pcm"
    ));
    let speech = LocalAudio::default();
    assert_eq!(
        speech.transcribe(home.path(), &recording).await,
        Err(GatewayError::Unsupported)
    );
    assert!(!models.join("packs/vi.tzf").exists());
    fs::write(&settings, br#"{"locale":"vi-VN","tinyasr_language":"en"}"#)?;
    let transcript = speech
        .transcribe(home.path(), &recording)
        .await
        .map_err(|error| anyhow::anyhow!("Gateway TinyASR fixture failed: {error:?}"))?;
    let command = wake_command("hey jerry", &transcript)
        .with_context(|| format!("Expected the fixture wake phrase in {transcript:?}"))?;
    assert_eq!(
        command
            .trim_end_matches(|ch: char| !ch.is_alphanumeric())
            .to_ascii_lowercase(),
        "turn down the volume"
    );
    assert!(!models.join("packs/vi.tzf").exists());
    fs::write(&settings, br#"{"locale":"en-US","tinyasr_language":"vi"}"#)?;
    assert_eq!(
        speech.transcribe(home.path(), &recording).await,
        Err(GatewayError::Unsupported)
    );
    assert!(
        !models.join("packs/vi.tzf").exists(),
        "a warm English cache cannot satisfy selected Vietnamese"
    );
    Ok(())
}
