//! Per-language wake phrase defaults. English and Vietnamese are owner-approved exact
//! values; every other localization is an authored candidate and remains user-editable.
use mercury_engine::transcribe::catalog;

pub fn default_phrase(language: &str) -> &'static str {
    catalog::normalize_language_code(language)
        .and_then(authored_phrase)
        .unwrap_or("Hey Souffle")
}

const AUTHORED_PHRASES: &[(&str, &str)] = &[
    ("af", "Haai, Souffle"),
    ("am", "ሃይ፣ ሱፍሌ"),
    ("ar", "يا سوفليه"),
    ("ar-DZ", "يا سوفليه"),
    ("ar-EG", "يا سوفليه"),
    ("ar-Gulf", "يا سوفليه"),
    ("ar-IQ", "يا سوفليه"),
    ("ar-LY", "يا سوفليه"),
    ("ar-Levantine", "يا سوفليه"),
    ("ar-MA", "يا سوفليه"),
    ("ar-MR", "يا سوفليه"),
    ("ar-SD", "يا سوفليه"),
    ("ar-TN", "يا سوفليه"),
    ("ar-YE", "يا سوفليه"),
    ("as", "হেই, সুফ্লে"),
    ("az", "Salam, Souffle"),
    ("ba", "Сәләм, Суфле"),
    ("be", "Гэй, Суфле"),
    ("bg", "Хей, Суфле"),
    ("bn", "হেই, সুফলে"),
    ("bs", "Hej, Souffle"),
    ("cs", "Ahoj Souffle"),
    ("da", "Hej, Souffle"),
    ("de", "Hey, Souffle"),
    ("el", "Έι, Σουφλέ"),
    ("en", "Hey Souffle"),
    ("es", "Oye, Souffle"),
    ("et", "Hei, Souffle"),
    ("fa", "سلام، سوفله"),
    ("fi", "Hei, Souffle"),
    ("fr", "Hé, Souffle"),
    ("gu", "હે, સૂફ્લે"),
    ("he", "היי, סופלה"),
    ("hi", "अरे, सूफ्ले"),
    ("hi-Deva", "अरे, सूफ्ले"),
    ("hr", "Hej, Souffle"),
    ("hu", "Szia, Souffle"),
    ("hy", "Հեյ, Սուֆլե"),
    ("id", "Hai, Souffle"),
    ("is", "Hæ, Souffle"),
    ("it", "Ehi, Souffle"),
    ("ja", "ねえ、スフレ"),
    ("ja-Hira", "ねえ、すふれ"),
    ("ja-Kana", "ネエ、スフレ"),
    ("ka", "ჰეი, სუფლე"),
    ("kk", "Сәлем, Суфле"),
    ("km", "សួស្តី, ស៊ូហ្វ្លេ"),
    ("kn", "ಹಾಯ್, ಸೂಫ್ಲೇ"),
    ("ko", "헤이, 수플레"),
    ("ku-Kurmanji", "Hey, Souffle"),
    ("ku-Sorani", "سڵاو، سوفلە"),
    ("ky", "Салам, Суфле"),
    ("lo", "ເຮີຍ, ຊູເຟລ"),
    ("lt", "Labas, Souffle"),
    ("lv", "Čau, Souffle"),
    ("mk", "Еј, Суфле"),
    ("ml", "ഹായ്, സൂഫ്ലേ"),
    ("mn", "Сайн уу, Суфле"),
    ("mr", "अरे, सूफ्ले"),
    ("mr-Deva", "अरे, सूफ्ले"),
    ("ms", "Hai, Souffle"),
    ("my", "ဟေး၊ ဆူဖလေး"),
    ("nl", "Hé, Souffle"),
    ("no-Bokmål", "Hei, Souffle"),
    ("no-Nynorsk", "Hei, Souffle"),
    ("or", "ହେ, ସୁଫ୍ଲେ"),
    ("pa", "ਹੇ, ਸੂਫਲੇ"),
    ("pl", "Hej Souffle"),
    ("pt", "Ei, Souffle"),
    ("ro", "Salut, Souffle"),
    ("ru", "Эй, Суфле"),
    ("si", "හේයි, සුෆ්ලේ"),
    ("sk", "Ahoj Souffle"),
    ("sl", "Hej, Souffle"),
    ("sq", "Ç'kemi, Souffle"),
    ("sr", "Хеј, Суфле"),
    ("sr-Latn", "Hej, Souffle"),
    ("sv", "Hej, Souffle"),
    ("ta", "ஹாய், சூஃபிளே"),
    ("te", "హే, సౌఫ్లే"),
    ("tg", "Салом, Суфле"),
    ("th", "หวัดดี, ซูเฟล่"),
    ("tk", "Salam, Souffle"),
    ("tr", "Selam, Souffle"),
    ("tt", "Сәлам, Суфле"),
    ("uk", "Гей, Суфле"),
    ("ur", "ارے، سوفلے"),
    ("uz-Cyrl", "Салом, Суфле"),
    ("uz-Latin-Russian", "Salom, Souffle"),
    ("uz-Latn", "Salom, Souffle"),
    ("vi", "Hey Sâu Phé"),
    ("yue", "喂，舒芙蕾"),
    ("zh-Hans", "嘿，舒芙蕾"),
    ("zh-Hant", "嘿，舒芙蕾"),
];

fn authored_phrase(code: &str) -> Option<&'static str> {
    AUTHORED_PHRASES
        .iter()
        .find_map(|(language, phrase)| (*language == code).then_some(*phrase))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn approved_defaults_and_authored_candidates_cover_the_pinned_languages() {
        assert_eq!(default_phrase("en"), "Hey Souffle");
        assert_eq!(default_phrase("vi"), "Hey Sâu Phé");
        assert_eq!(default_phrase("zh-Hans"), "嘿，舒芙蕾");
        assert_eq!(default_phrase("zh-Hant"), "嘿，舒芙蕾");
        assert_eq!(default_phrase("zh-TW"), "嘿，舒芙蕾");
        for code in catalog::PACKS.iter().flat_map(|pack| pack.languages) {
            let phrase = authored_phrase(code)
                .unwrap_or_else(|| panic!("missing authored wake phrase: {code}"));
            assert!(!phrase.trim().is_empty(), "{code}");
        }
    }
}
