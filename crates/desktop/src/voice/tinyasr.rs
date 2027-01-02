//! The TinyASR language picker. Section and divider entries are display-only; selecting
//! them is ignored by the update handler. Every selectable row maps to one manifest code.
use mercury_engine::transcribe::catalog;
use std::fmt;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Choice {
    Section(&'static str),
    Divider,
    Language(&'static str),
}

impl Choice {
    pub fn code(&self) -> Option<&'static str> {
        match self {
            Self::Language(code) => Some(code),
            Self::Section(_) | Self::Divider => None,
        }
    }

    pub fn for_code(code: &str) -> Option<Self> {
        catalog::normalize_language_code(code).map(Self::Language)
    }

    pub fn all() -> Vec<Self> {
        let mut values = vec![Self::Section("Recommended")];
        for (_, codes) in catalog::RECOMMENDED {
            values.extend(codes.iter().copied().map(Self::Language));
        }
        values.push(Self::Divider);
        values.push(Self::Section("Other supported languages"));
        let mut rest: Vec<_> = catalog::PACKS
            .iter()
            .flat_map(|pack| pack.languages.iter().copied())
            .filter(|code| !catalog::is_recommended(code))
            .collect();
        rest.sort_unstable_by_key(|code| code.to_ascii_lowercase());
        values.extend(rest.into_iter().map(Self::Language));
        values
    }
}

impl fmt::Display for Choice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Section(name) => write!(f, "{name}"),
            Self::Divider => f.write_str("────────────────────────────"),
            Self::Language(code) => write!(f, "{} ({code})", language_name(code)),
        }
    }
}

const LANGUAGE_NAMES: &[(&str, &str)] = &[
    ("en", "English"),
    ("zh-Hans", "Chinese (Simplified)"),
    ("zh-Hant", "Chinese (Traditional)"),
    ("vi", "Vietnamese"),
    ("ru", "Russian"),
    ("uk", "Ukrainian"),
    ("es", "Spanish"),
    ("it", "Italian"),
    ("pt", "Portuguese"),
    ("fr", "French"),
    ("de", "German"),
    ("pl", "Polish"),
    ("cs", "Czech"),
    ("sk", "Slovak"),
    ("nl", "Dutch"),
    ("sv", "Swedish"),
    ("no-Bokmål", "Norwegian Bokmål"),
    ("no-Nynorsk", "Norwegian Nynorsk"),
    ("da", "Danish"),
    ("is", "Icelandic"),
    ("af", "Afrikaans"),
    ("ro", "Romanian"),
    ("sq", "Albanian"),
    ("hu", "Hungarian"),
    ("fi", "Finnish"),
    ("et", "Estonian"),
    ("el", "Greek"),
    ("bg", "Bulgarian"),
    ("sr", "Serbian (Cyrillic)"),
    ("sr-Latn", "Serbian (Latin)"),
    ("hr", "Croatian"),
    ("bs", "Bosnian"),
    ("sl", "Slovenian"),
    ("mk", "Macedonian"),
    ("be", "Belarusian"),
    ("lt", "Lithuanian"),
    ("lv", "Latvian"),
    ("bn", "Bengali"),
    ("hi", "Hindi"),
    ("hi-Deva", "Hindi"),
    ("mr", "Marathi"),
    ("mr-Deva", "Marathi"),
    ("ur", "Urdu"),
    ("gu", "Gujarati"),
    ("pa", "Punjabi"),
    ("si", "Sinhala"),
    ("or", "Odia"),
    ("as", "Assamese"),
    ("ta", "Tamil"),
    ("te", "Telugu"),
    ("kn", "Kannada"),
    ("ml", "Malayalam"),
    ("tg", "Tajik"),
    ("th", "Thai"),
    ("lo", "Lao"),
    ("tk", "Turkmen"),
    ("tr", "Turkish"),
    ("az", "Azerbaijani"),
    ("tt", "Tatar"),
    ("ba", "Bashkir"),
    ("uz-Latn", "Uzbek (Latin)"),
    ("uz-Cyrl", "Uzbek (Cyrillic)"),
    ("uz-Latin-Russian", "Uzbek (Latin, Russian convention)"),
    ("yue", "Cantonese"),
    ("ja", "Japanese"),
    ("ja-Hira", "Japanese (Hiragana)"),
    ("ja-Kana", "Japanese (Katakana)"),
    ("ko", "Korean"),
    ("km", "Khmer"),
    ("ka", "Georgian"),
    ("hy", "Armenian"),
    ("kk", "Kazakh"),
    ("ky", "Kyrgyz"),
    ("mn", "Mongolian"),
    ("my", "Burmese"),
    ("ku-Kurmanji", "Kurdish (Kurmanji)"),
    ("ku-Sorani", "Kurdish (Sorani)"),
    ("fa", "Persian"),
    ("he", "Hebrew"),
    ("id", "Indonesian"),
    ("ms", "Malay"),
    ("am", "Amharic"),
    ("ar", "Arabic"),
    ("ar-EG", "Arabic (Egypt)"),
    ("ar-Levantine", "Arabic (Levantine)"),
    ("ar-Gulf", "Arabic (Gulf)"),
    ("ar-IQ", "Arabic (Iraq)"),
    ("ar-MA", "Arabic (Morocco)"),
    ("ar-DZ", "Arabic (Algeria)"),
    ("ar-TN", "Arabic (Tunisia)"),
    ("ar-LY", "Arabic (Libya)"),
    ("ar-SD", "Arabic (Sudan)"),
    ("ar-YE", "Arabic (Yemen)"),
    ("ar-MR", "Arabic (Mauritania)"),
];

fn language_name(code: &str) -> &'static str {
    LANGUAGE_NAMES
        .iter()
        .find_map(|(language, name)| (*language == code).then_some(*name))
        .unwrap_or("Other")
}

/// Resolve one canonical pack code without rewriting legacy saved settings.
/// `app_language` is the already selected saved application/system language.
pub(super) fn resolve_language(
    explicit: &str,
    legacy_locale: &str,
    app_language: &str,
) -> &'static str {
    [explicit, legacy_locale, app_language]
        .into_iter()
        .find_map(catalog::normalize_language_code)
        .unwrap_or("en")
}

pub(super) struct Settings<'a> {
    pub draft: &'a str,
    pub applied: &'a str,
    pub installed: bool,
    pub installing: bool,
    pub can_apply: bool,
    pub native_microphone: bool,
}

impl Settings<'_> {
    pub(super) fn status(&self) -> String {
        let readiness = if self.installed {
            "installed"
        } else {
            "not installed"
        };
        format!(
            "Selected: {} ({readiness}) · Applied: {}",
            self.draft, self.applied
        )
    }
}

/// A pure renderer: gateway setup must not depend on microphone/bundle availability.
pub(super) fn settings<'a, Message: Clone + 'a>(
    state: Settings<'a>,
    muted: iced::Color,
    select: impl Fn(Choice) -> Message + 'a,
    apply: Message,
) -> iced::Element<'a, Message> {
    use iced::{
        Alignment,
        widget::{button, column, pick_list, row, text},
    };
    let title = if state.native_microphone {
        "Gateway voice notes (TinyASR)"
    } else {
        "Dictation & gateway voice notes (TinyASR)"
    };
    let help = if state.native_microphone {
        "Gateway voice notes use this TinyASR language pack and shared VAD. The microphone above still uses Apple Speech and its own locale."
    } else {
        "Dictation, wake listening and gateway voice notes use the applied TinyASR language pack and shared VAD."
    };
    let label = if state.installing {
        "Installing…"
    } else if state.installed {
        "Apply language"
    } else {
        "Download & Apply"
    };
    let selected: iced::Element<'a, Message> = if state.installing {
        text(
            Choice::for_code(state.draft)
                .map_or_else(|| state.draft.to_owned(), |choice| choice.to_string()),
        )
        .size(12)
        .into()
    } else {
        pick_list(Choice::all(), Choice::for_code(state.draft), select)
            .placeholder("Choose language")
            .text_size(12)
            .padding(8)
            .into()
    };
    column![
        text(title).size(14),
        text(help).size(12).color(muted),
        text("Downloads happen only when you press Download & Apply. Recognition never downloads or repairs models; audio stays on this computer.").size(12).color(muted),
        row![text("TinyASR language").size(13).width(110), selected].spacing(12).align_y(Alignment::Center),
        row![
            button(text(label).size(12)).on_press_maybe(state.can_apply.then_some(apply)).padding([6, 12]),
            text(state.status()).size(12).color(muted),
        ].spacing(12).align_y(Alignment::Center),
    ].spacing(12).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picker_has_one_recommended_section_then_a_divider_and_every_other_code_once() {
        let items = Choice::all();
        let section = items
            .iter()
            .position(|item| *item == Choice::Section("Recommended"))
            .unwrap();
        let divider = items
            .iter()
            .position(|item| *item == Choice::Divider)
            .unwrap();
        let other = items
            .iter()
            .position(|item| *item == Choice::Section("Other supported languages"))
            .unwrap();
        assert_eq!(section, 0);
        assert!(section < divider && divider < other);
        let codes: Vec<_> = items.iter().filter_map(Choice::code).collect();
        assert_eq!(codes.len(), 94);
        assert_eq!(
            codes
                .iter()
                .collect::<std::collections::BTreeSet<_>>()
                .len(),
            94
        );
        assert_eq!(&codes[..6], ["en", "zh-Hans", "zh-Hant", "vi", "ru", "uk"]);
        assert!(Choice::for_code("zh-TW").is_some_and(|choice| choice.code() == Some("zh-Hant")));
        assert_eq!(Choice::Section("Recommended").code(), None);
        assert_eq!(Choice::Divider.code(), None);
        for code in codes {
            assert_ne!(language_name(code), "Other", "missing label for {code}");
        }
    }
}
