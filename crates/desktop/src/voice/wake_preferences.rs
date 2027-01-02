//! Per-language wake settings and legacy compatibility. No model/device work.
use super::*;
use mercury_engine::transcribe::catalog;

/// One canonical per-language override. A present empty value explicitly chooses
/// the authored default, even when an unassigned legacy global fallback exists.
#[derive(Clone, Debug, Default, serde::Serialize)]
#[serde(transparent)]
pub(super) struct Overrides(std::collections::BTreeMap<String, String>);

const MAX_OVERRIDES: usize = 94;
const MAX_PHRASE_BYTES: usize = 128;

fn override_key(raw: &str) -> Result<&'static str, String> {
    if raw.len() > 64 {
        return Err("Wake language key is too long.".into());
    }
    catalog::normalize_language_code(raw)
        .ok_or_else(|| "Choose a supported wake phrase language.".into())
}

fn override_value(raw: &str) -> Result<String, String> {
    if raw.len() > MAX_PHRASE_BYTES {
        return Err("A wake phrase must be at most 128 UTF-8 bytes.".into());
    }
    let phrase = raw.trim();
    if !phrase.is_empty() && !phrase.chars().any(char::is_alphanumeric) {
        return Err("Enter a wake phrase with at least one word.".into());
    }
    Ok(phrase.to_owned())
}

impl Overrides {
    pub(super) fn get(&self, language: &str) -> Option<&str> {
        self.0.get(override_key(language).ok()?).map(String::as_str)
    }

    pub(super) fn set(&mut self, language: &str, phrase: &str) -> Result<(), String> {
        let key = override_key(language)?;
        let value = override_value(phrase)?;
        if self.0.len() == MAX_OVERRIDES && !self.0.contains_key(key) {
            return Err("At most 94 wake phrase overrides are supported.".into());
        }
        // Retain an empty entry: removing it could revive the legacy fallback.
        self.0.insert(key.to_owned(), value);
        Ok(())
    }
}

impl<'de> serde::Deserialize<'de> for Overrides {
    fn deserialize<D: serde::Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
        struct Entries;
        impl<'de> serde::de::Visitor<'de> for Entries {
            type Value = Overrides;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("at most 94 language-to-wake-phrase entries")
            }

            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut input: A,
            ) -> Result<Overrides, A::Error> {
                let mut values = std::collections::BTreeMap::new();
                let mut count = 0;
                while let Some((raw_key, raw_value)) = input.next_entry::<String, String>()? {
                    count += 1;
                    if count > MAX_OVERRIDES {
                        return Err(serde::de::Error::custom(
                            "At most 94 wake phrase overrides are supported.",
                        ));
                    }
                    let key = override_key(&raw_key).map_err(serde::de::Error::custom)?;
                    let value = override_value(&raw_value).map_err(serde::de::Error::custom)?;
                    if values.insert(key.to_owned(), value).is_some() {
                        return Err(serde::de::Error::custom(
                            "Duplicate normalized wake phrase language.",
                        ));
                    }
                }
                Ok(Overrides(values))
            }
        }
        input.deserialize_map(Entries)
    }
}

impl Preferences {
    /// A key is never taken from the TinyASR picker draft. On macOS it belongs
    /// exclusively to the native microphone locale, not the gateway pack.
    pub(super) fn wake_language(&self) -> Option<&'static str> {
        #[cfg(not(target_os = "macos"))]
        {
            Some(self.tinyasr_language())
        }
        #[cfg(target_os = "macos")]
        {
            let locale = self.speech_locale();
            if locale.trim().is_empty() {
                Some("en")
            } else {
                mercury_engine::transcribe::catalog::normalize_language_code(locale)
            }
        }
    }

    pub(super) fn default_phrase(&self) -> &'static str {
        wake_phrases::default_phrase(self.wake_language().unwrap_or("en"))
    }

    pub(super) fn legacy_wake_phrase(&self) -> Option<&str> {
        let phrase = self.wake_phrase.trim();
        (!phrase.is_empty() && (self.wake_phrase_explicit || phrase != WAKE_PHRASE))
            .then_some(phrase)
    }

    pub(super) fn automatic_wake_phrase(&self) -> bool {
        match self
            .wake_language()
            .and_then(|key| self.wake_phrase_overrides.get(key))
        {
            Some(value) => value.is_empty(),
            None => self.legacy_wake_phrase().is_none(),
        }
    }

    pub(crate) fn active_wake_phrase(&self) -> &str {
        match self
            .wake_language()
            .and_then(|key| self.wake_phrase_overrides.get(key))
        {
            Some("") => self.default_phrase(),
            Some(value) => value,
            None => self
                .legacy_wake_phrase()
                .unwrap_or_else(|| self.default_phrase()),
        }
    }
}

impl State {
    pub(super) fn wake_phrase_text(&self) -> &str {
        let Some(language) = self.preferences.wake_language() else {
            return "";
        };
        self.wake_phrase_edits
            .get(language)
            .map(String::as_str)
            .or_else(|| self.preferences.wake_phrase_overrides.get(language))
            .or_else(|| self.preferences.legacy_wake_phrase())
            .unwrap_or("")
    }

    pub(super) fn refresh_wake_phrase_draft(&mut self) {
        self.wake_phrase_draft = self.wake_phrase_text().to_owned();
    }

    pub(super) fn edit_wake_phrase(&mut self, language: Option<&str>, value: String) {
        if value.len() > 128 {
            return;
        }
        let Some(language) =
            language.and_then(mercury_engine::transcribe::catalog::normalize_language_code)
        else {
            self.error = Some(
                "Choose a supported microphone locale before customizing a wake phrase.".into(),
            );
            return;
        };
        // Canonical catalog keys bound this cache to the same 94 languages.
        self.wake_phrase_edits.insert(language.to_owned(), value);
        self.refresh_wake_phrase_draft();
        self.error = None;
    }
}

impl Mercury {
    pub(super) fn save_wake_settings(&mut self, requested: Option<String>) -> Task<Message> {
        let language = match requested {
            Some(key) => match mercury_engine::transcribe::catalog::normalize_language_code(&key) {
                Some(code) => Some(code),
                None => {
                    self.voice.error = Some("Choose a supported wake phrase language.".into());
                    return Task::none();
                }
            },
            None => self.voice.preferences.wake_language(),
        };
        let edit = language.and_then(|key| {
            self.voice
                .wake_phrase_edits
                .get(key)
                .map(|value| (key, value.clone()))
        });
        let result = Session::default_dir()
            .map_err(|error| error.to_string())
            .and_then(|dir| {
                crate::credential_files::try_update_json::<Preferences>(
                    &dir.join("voice-settings.json"),
                    |saved| {
                        saved.locale.clone_from(&self.voice.preferences.locale);
                        if let Some((key, phrase)) = &edit {
                            saved.wake_phrase_overrides.set(key, phrase)?;
                        }
                        // Deliberately retain wake_phrase and its explicit flag as unassigned legacy data.
                        Ok(())
                    },
                )
            });
        match result {
            Ok(saved) => {
                self.voice.preferences.wake_phrase_overrides = saved.wake_phrase_overrides;
                if let Some((key, _)) = edit {
                    self.voice.wake_phrase_edits.remove(key);
                }
                self.voice.refresh_wake_phrase_draft();
                self.voice.error = None;
                self.note(tr("Voice settings saved"));
                if self.voice.wake_listening {
                    self.voice.cancel_input();
                }
            }
            Err(error) => self.voice.error = Some(error),
        }
        Task::none()
    }
}

/// The legacy global value is disclosed, never silently assigned to a language.
pub(super) fn phrase_settings(app: &Mercury) -> Element<'_, Message> {
    let p = ui::palette(app.dark);
    let mut body = column![
        checkbox(app.voice.preferences.wake_word)
            .label(tr("Listen for a wake phrase"))
            .on_toggle(|value| Message::Voice(Action::Wake(value)))
            .text_size(12)
    ]
    .spacing(12);
    if let Some(legacy) = app.voice.preferences.legacy_wake_phrase() {
        body = body.push(text(format!("Unassigned legacy wake phrase: {legacy}. It remains the fallback only for languages without an override; blank explicitly chooses that language's localized default.")).size(12).color(p.muted));
    }
    let Some(language) = app.voice.preferences.wake_language() else {
        return body.push(text("Choose a supported microphone locale to edit its wake phrase. The legacy value is retained, not assigned to English.").size(12).color(p.muted)).into();
    };
    body = body
        .push(
            text(format!(
                "Wake phrase language: {language} · empty uses its localized default"
            ))
            .size(12)
            .color(p.muted),
        )
        .push(
            row![
                text(tr("Wake phrase")).size(13).width(110),
                text_input(
                    app.voice.preferences.default_phrase(),
                    app.voice.wake_phrase_text()
                )
                .on_input(move |value| Message::Voice(Action::WakePhraseFor(
                    language.to_owned(),
                    value
                )))
                .on_submit(Message::Voice(Action::SaveWakePhrase(language.to_owned())))
                .size(12)
                .padding(8)
            ]
            .spacing(12)
            .align_y(Alignment::Center),
        )
        .push(
            button(text(tr("Save voice settings")).size(12))
                .on_press(Message::Voice(Action::SaveWakePhrase(language.to_owned())))
                .padding([6, 12]),
        );
    if let Some(legacy) = app.voice.preferences.legacy_wake_phrase() {
        body = body.push(
            button(text("Use legacy phrase for this language").size(12))
                .on_press(Message::Voice(Action::WakePhraseFor(
                    language.to_owned(),
                    legacy.to_owned(),
                )))
                .padding([6, 12]),
        );
    }
    body.into()
}
