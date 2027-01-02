//! Native TinyASR adapter. The engine owns verified model download/extraction;
//! this crate only loads installed `.tzf` and Silero VAD files and transcribes PCM.
use anyhow::{Context, Result, ensure};
use std::path::Path;
use tinyasr::{Event, Models, Options, Session, Word};

pub const SAMPLE_RATE: usize = 16_000;
const FEED_SAMPLES: usize = 320 * SAMPLE_RATE / 1_000;

pub struct Recognizer {
    models: Models,
}

impl Recognizer {
    /// Load one installed language pack and the shared installed Silero VAD file.
    pub fn load(asr: &Path, vad: &Path) -> Result<Self> {
        let models = Models::load_file(asr, vad)
            .map_err(anyhow::Error::msg)
            .context("Could not load the installed TinyASR/VAD models")?;
        Ok(Self { models })
    }

    /// Check whether this loaded pack accepts the requested single language.
    /// This constructs no retained session and performs no audio inference.
    pub fn validate_language(&self, language: &str) -> Result<()> {
        Session::new(&self.models, language, Options::default())
            .map(|_| ())
            .map_err(anyhow::Error::msg)
    }

    /// Recognize mono 16 kHz PCM in the selected language. Cancellation is checked
    /// between 320 ms feeds; TinyASR has no in-call abort hook.
    pub fn transcribe(
        &mut self,
        samples: &[i16],
        language: &str,
        cancelled: impl Fn() -> bool,
    ) -> Result<String> {
        if samples.is_empty() || cancelled() {
            return Ok(String::new());
        }
        ensure!(
            !language.trim().is_empty(),
            "Choose one installed TinyASR language"
        );
        let pcm = pcm_f32(samples);
        let mut session = Session::new(&self.models, language, Options::default())
            .map_err(anyhow::Error::msg)
            .with_context(|| format!("TinyASR pack does not support language {language:?}"))?;
        let mut text = String::new();
        for chunk in pcm.chunks(FEED_SAMPLES) {
            if cancelled() {
                return Ok(String::new());
            }
            append_events(&mut text, session.push(chunk));
        }
        if cancelled() {
            return Ok(String::new());
        }
        Ok(finish_transcript(text, || session.finish(), cancelled))
    }
}

fn pcm_f32(samples: &[i16]) -> Vec<f32> {
    samples
        .iter()
        .map(|&sample| f32::from(sample) / 32768.0)
        .collect()
}

fn finish_transcript(
    mut text: String,
    finish: impl FnOnce() -> Vec<Event>,
    cancelled: impl Fn() -> bool,
) -> String {
    let events = finish();
    if cancelled() {
        return String::new();
    }
    append_events(&mut text, events);
    text
}

fn append_events(text: &mut String, events: Vec<Event>) {
    for event in events {
        match event {
            Event::Commit(words) => append_words(text, words),
            Event::Replace(words) => {
                text.clear();
                append_words(text, words);
            }
            Event::Partial { .. } | Event::Eou { .. } => {}
        }
    }
}

fn append_words(text: &mut String, words: Vec<Word>) {
    for word in words {
        if !text.is_empty() && !word.join {
            text.push(' ');
        }
        text.push_str(&word.text);
    }
}

fn is_han(ch: char) -> bool {
    matches!(ch, '〇' | '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}'
        | '\u{f900}'..='\u{faff}' | '\u{20000}'..='\u{2fa1f}' | '\u{30000}'..='\u{3347f}')
}

/// Keep adjacent Chinese text together when stitching windows or adding dictation.
pub fn speech_separator(left: &str, right: &str) -> &'static str {
    let (Some(last), Some(first)) = (left.chars().next_back(), right.chars().next()) else {
        return "";
    };
    let chinese = |ch| is_han(ch) || "、。！？，：；…“”‘’《》「」『』（）".contains(ch);
    if last.is_whitespace() || first.is_whitespace() || (chinese(last) && chinese(first)) {
        ""
    } else {
        " "
    }
}

/// Match whole words at the start, ignoring punctuation/case. Return the remaining
/// command as originally transcribed, without the punctuation following the wake phrase.
pub fn wake_command<'a>(phrase: &str, transcript: &'a str) -> Option<&'a str> {
    fn words(mut text: &str) -> impl Iterator<Item = (usize, &str)> {
        let len = text.len();
        std::iter::from_fn(move || {
            text = text.trim_start_matches(|ch: char| !ch.is_alphanumeric());
            let mut chars = text.char_indices();
            let (_, first) = chars.next()?;
            let end = if is_han(first) {
                first.len_utf8()
            } else {
                chars
                    .find(|&(_, ch)| !ch.is_alphanumeric() || is_han(ch))
                    .map_or(text.len(), |(at, _)| at)
            };
            let (word, rest) = text.split_at(end);
            text = rest;
            Some((len - rest.len(), word))
        })
    }
    let mut actual = words(transcript);
    let mut end = None;
    for (_, expected) in words(phrase) {
        let (at, observed) = actual.next()?;
        if expected.to_lowercase() != observed.to_lowercase() {
            return None;
        }
        end = Some(at);
    }
    let rest = &transcript[end?..];
    // Keep the existing whole-word assertion: a tight ASCII hyphen suffix is
    // part of the last word, not a command. Whitespace before it still delimits
    // a command, and custom phrases containing a hyphen continue to match.
    if rest
        .strip_prefix('-')
        .is_some_and(|tail| tail.chars().next().is_some_and(char::is_alphanumeric))
    {
        return None;
    }
    Some(
        rest.trim_start_matches(|ch: char| !ch.is_alphanumeric())
            .trim_end(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn word(text: &str, join: bool) -> Word {
        Word {
            text: text.into(),
            start: 0.0,
            end: 0.1,
            join,
        }
    }

    #[test]
    fn signed_pcm_maps_to_tinyasr_range_without_overflow() {
        assert_eq!(
            pcm_f32(&[i16::MIN, -1, 0, 1, i16::MAX]),
            [-1.0, -1.0 / 32768.0, 0.0, 1.0 / 32768.0, 32767.0 / 32768.0]
        );
    }

    #[test]
    fn tinyasr_join_flags_preserve_latin_spaces_and_han_adjacency() {
        let mut text = String::new();
        append_words(
            &mut text,
            vec![
                word("Hello", false),
                word("world", false),
                word("你", true),
                word("好", true),
            ],
        );
        assert_eq!(text, "Hello world你好");
    }

    #[test]
    fn tinypar_replace_replaces_prior_commits_without_leaving_stale_tail() {
        let mut text = String::new();
        append_events(&mut text, vec![Event::Commit(vec![word("rough", false)])]);
        append_events(
            &mut text,
            vec![Event::Replace(vec![
                word("final", false),
                word("text", false),
            ])],
        );
        assert_eq!(text, "final text");
    }

    #[test]
    fn wake_command_remains_custom_and_script_aware() {
        assert_eq!(
            wake_command("Hey Sâu Phé", "Hey, SÂU PHÉ! Mở ghi chú."),
            Some("Mở ghi chú.")
        );
        assert_eq!(
            wake_command("嘿，舒芙蕾", "嘿，舒芙蕾打开笔记"),
            Some("打开笔记")
        );
        assert_eq!(wake_command("嘿，舒芙蕾", "请说嘿舒芙蕾"), None);
        assert_eq!(wake_command("Hey Souffle", "Hey Souffle-ish"), None);
    }

    #[test]
    fn separators_do_not_split_adjacent_han_words() {
        assert_eq!(speech_separator("你好", "世界"), "");
        assert_eq!(speech_separator("Hello", "world"), " ");
        assert_eq!(speech_separator("hello ", "world"), "");
    }
}

// Deterministic lifecycle regressions plus explicitly provisioned real-model coverage.
#[cfg(test)]
mod lifecycle_regressions {
    use super::*;
    use std::cell::Cell;

    fn word(text: &str, join: bool) -> Word {
        Word {
            text: text.into(),
            start: 0.0,
            end: 0.1,
            join,
        }
    }

    #[test]
    fn cached_models_can_cross_the_blocking_worker_boundary() {
        fn send<T: Send>() {}
        fn send_sync<T: Send + Sync>() {}
        send::<Recognizer>();
        send_sync::<Models>();
        // Session/Options need not be Send: create, use and drop them on the
        // same blocking worker. Do not add unsafe impls to make them transferable.
    }

    #[test]
    fn cancellation_during_finish_discards_both_committed_and_final_text() {
        let cancelled = Cell::new(false);
        let finish_calls = Cell::new(0);
        let text = finish_transcript(
            "already committed".into(),
            || {
                finish_calls.set(finish_calls.get() + 1);
                cancelled.set(true);
                vec![Event::Commit(vec![word("late final", false)])]
            },
            || cancelled.get(),
        );
        assert_eq!(finish_calls.get(), 1);
        assert_eq!(text, "");
    }

    #[test]
    fn finish_keeps_every_commit_but_not_partial_or_eou_text() {
        let text = finish_transcript(
            "first".into(),
            || {
                vec![
                    Event::Partial {
                        open: vec![word("provisional", false)],
                        tail: vec![word("tail", false)],
                    },
                    Event::Commit(vec![word("second", false)]),
                    Event::Eou { at: 1.0, p: 0.9 },
                    Event::Commit(vec![word("你", true), word("好", true)]),
                ]
            },
            || false,
        );
        assert_eq!(text, "first second你好");
    }

    #[test]
    fn replace_is_session_wide_and_an_empty_replace_clears_old_text() {
        let text = finish_transcript(
            "stale committed prefix".into(),
            || {
                vec![
                    Event::Commit(vec![word("old", false)]),
                    Event::Replace(vec![word("replacement", false)]),
                    Event::Commit(vec![word("suffix", false)]),
                ]
            },
            || false,
        );
        assert_eq!(text, "replacement suffix");
        let text = finish_transcript(text, || vec![Event::Replace(vec![])], || false);
        assert_eq!(text, "");
    }

    #[test]
    fn wake_suffix_guard_does_not_break_custom_hyphenated_phrases() {
        assert_eq!(wake_command("Hey Souffle", "Hey Souffle-ish"), None);
        assert_eq!(
            wake_command("Hey Souffle-ish", "HEY SOUFFLE-ISH! Read this."),
            Some("Read this.")
        );
        assert_eq!(
            wake_command("Hey Souffle", "Hey Souffle - open notes"),
            Some("open notes")
        );
        assert_eq!(wake_command("Hey Souffle", "Hey Souffle-"), Some(""));
    }

    // Preserve the old backend-independent guards removed with the Whisper
    // decoder tests. These are arbitrary custom phrases, not default settings.
    #[test]
    fn wake_command_handles_contiguous_han_and_mixed_scripts() {
        assert_eq!(
            wake_command("你好水星", "你好水星打开笔记"),
            Some("打开笔记")
        );
        assert_eq!(
            wake_command("你好水星", "你好，水星！打開筆記。"),
            Some("打開筆記。")
        );
        assert_eq!(wake_command("你好水星", "你 好 水 星。"), Some(""));
        assert_eq!(
            wake_command("你好 Mercury", "你好Mercury查一下"),
            Some("查一下")
        );
        assert_eq!(wake_command("你好水星", "请说你好水星"), None);
        assert_eq!(wake_command("你好水星", "你好火星打开笔记"), None);
        assert_eq!(wake_command("你好 Mercury", "你好Mercuryish"), None);
    }

    #[test]
    fn wake_command_preserves_the_suffix_after_multibyte_names_and_punctuation() {
        let phrase = "Mercury 𠮷野";
        assert_eq!(
            wake_command(phrase, "「MERCURY𠮷野」，播放 A/B！  "),
            Some("播放 A/B！")
        );
        assert_eq!(wake_command(phrase, "Mercury𠮷"), None);
        assert_eq!(wake_command(phrase, "Mercury2𠮷野播放"), None);
    }

    #[test]
    fn wake_phrase_only_matches_whole_words_at_the_start() {
        assert_eq!(
            wake_command("Hey Jerry", "Hey, Jerry! Open my notes."),
            Some("Open my notes.")
        );
        assert_eq!(
            wake_command("Hey Mercury", "HEY, MERCURY! Read this."),
            Some("Read this.")
        );
        assert_eq!(wake_command("Hey Mercury", "Hey Mercuryish"), None);
        assert_eq!(wake_command("hey jerry", "HEY JERRY."), Some(""));
        assert_eq!(wake_command("hey jerry", "Okay, hey Jerry."), None);
        assert_eq!(wake_command("hey jerry", "Hey Terry!"), None);
        assert_eq!(wake_command("hey jerry", "Hey Jerrys"), None);
        assert_eq!(wake_command(" ... ", "Hello"), None);
        assert_eq!(wake_command("Hé Jerry", "HÉ Jerry, ça va?"), Some("ça va?"));
    }

    #[test]
    fn joins_han_speech_across_windows_without_inserting_spaces() {
        for (left, right) in [
            ("", "你好"),
            ("你好", ""),
            ("您好", "水星"),
            ("𠮷", "野"),
            ("二〇", "二六"),
            ("台灣，", "天氣"),
            ("台北", "。"),
            ("hello ", "world"),
            ("hello", "\u{3000}水星"),
        ] {
            assert_eq!(speech_separator(left, right), "");
        }
        assert_eq!(speech_separator("hello", "world"), " ");
        assert_eq!(speech_separator("Mercury", "语音"), " ");
        assert_eq!(speech_separator("語音", "Mercury"), " ");
    }

    #[test]
    #[ignore = "requires explicitly provisioned pinned TinyASR and VAD; run exact fixture selector"]
    fn pinned_tinyasr_native_preserves_pcm_and_wake_contract() -> Result<()> {
        let source = std::env::var_os("MERCURY_TEST_TINYASR_DIR")
            .context("MERCURY_TEST_TINYASR_DIR is required for this explicit fixture test")?;
        let source = std::path::PathBuf::from(source);
        let mut recognizer = Recognizer::load(
            &source.join("en-ru-uk.tzf"),
            &source.join("silero_vad.onnx"),
        )?;
        let normalize = |text: &str| {
            text.split(|ch: char| !ch.is_alphabetic())
                .filter(|word| !word.is_empty())
                .collect::<Vec<_>>()
                .join(" ")
                .to_ascii_lowercase()
        };
        let clips: &[(&[u8], &str, Option<&str>)] = &[
            (
                include_bytes!("../tests/fixtures/1.pcm"),
                "hey jerry turn down the volume",
                Some("turn down the volume"),
            ),
            (
                include_bytes!("../tests/fixtures/2.pcm"),
                "terry open my notes",
                None,
            ),
            (
                include_bytes!("../tests/fixtures/3.pcm"),
                "i keep saying hey jerry but nothing happens",
                None,
            ),
        ];
        for &(bytes, spoken, command) in clips {
            assert_eq!(bytes.len() % 2, 0);
            let pcm: Vec<_> = bytes
                .chunks_exact(2)
                .map(|pair| i16::from_le_bytes([pair[0], pair[1]]))
                .collect();
            let transcript = recognizer.transcribe(&pcm, "en", || false)?;
            assert!(
                normalize(&transcript).ends_with(spoken),
                "expected {spoken:?}, got {transcript:?}"
            );
            assert_eq!(
                wake_command("hey jerry", &transcript)
                    .map(normalize)
                    .as_deref(),
                command
            );
            assert_eq!(recognizer.transcribe(&pcm, "en", || true)?, "");
        }
        assert_eq!(recognizer.transcribe(&[0; 4096], "en", || false)?, "");
        assert_eq!(recognizer.transcribe(&[], "en", || false)?, "");
        for language in ["", "invalid", "vi", "en,ru"] {
            assert!(
                recognizer
                    .transcribe(&[0; 100], language, || false)
                    .is_err()
            );
        }
        Ok(())
    }
}
