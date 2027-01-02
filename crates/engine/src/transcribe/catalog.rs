//! Immutable TinyASR v10 language packs and their pinned download identities.

pub const HF_REVISION: &str = "688bb321efd4609a4ff1378647faba0a6ce4e48e";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CompressedAsset {
    pub file: &'static str,
    pub url: &'static str,
    pub bytes: u64,
    pub sha256: &'static str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pack {
    pub id: &'static str,
    pub asset: CompressedAsset,
    pub languages: &'static [&'static str],
}

pub const VAD: CompressedAsset = CompressedAsset {
    file: "silero_vad.onnx.gz",
    url: "https://huggingface.co/TelegramMessenger/TinyASR/resolve/688bb321efd4609a4ff1378647faba0a6ce4e48e/models/silero_vad.onnx.gz",
    bytes: 1936861,
    sha256: "4f4fd094f7d05a852d037c5c190c91fd2c0b87047f4f788da63ad7322e7fbc13",
};

pub const PACKS: &[Pack] = &[
    Pack {
        id: "am",
        asset: CompressedAsset {
            file: "am.tzf",
            url: "https://huggingface.co/TelegramMessenger/TinyASR/resolve/688bb321efd4609a4ff1378647faba0a6ce4e48e/models/am.tzf.gz",
            bytes: 36730123,
            sha256: "51a75b6df8bdc1b1d220015c5a9849499dfe63b8e1c59b7e9d4fa5777f6bb827",
        },
        languages: &["am"],
    },
    Pack {
        id: "ar",
        asset: CompressedAsset {
            file: "ar.tzf",
            url: "https://huggingface.co/TelegramMessenger/TinyASR/resolve/688bb321efd4609a4ff1378647faba0a6ce4e48e/models/ar.tzf.gz",
            bytes: 31288180,
            sha256: "ab77dcb6a17fd2b4b0d0ecf1534f6b1147ab28dbabcd6e5a4c4340bdd5eeb4e3",
        },
        languages: &[
            "ar",
            "ar-EG",
            "ar-Levantine",
            "ar-Gulf",
            "ar-IQ",
            "ar-MA",
            "ar-DZ",
            "ar-TN",
            "ar-LY",
            "ar-SD",
            "ar-YE",
            "ar-MR",
        ],
    },
    Pack {
        id: "be",
        asset: CompressedAsset {
            file: "be.tzf",
            url: "https://huggingface.co/TelegramMessenger/TinyASR/resolve/688bb321efd4609a4ff1378647faba0a6ce4e48e/models/be.tzf.gz",
            bytes: 36771925,
            sha256: "550c75a2e67f7d9a8f9a294a30d174ea3d4e6823035ce7905581f034c406f744",
        },
        languages: &["be"],
    },
    Pack {
        id: "bg-sr-hr-bs-sl-mk",
        asset: CompressedAsset {
            file: "bg-sr-hr-bs-sl-mk.tzf",
            url: "https://huggingface.co/TelegramMessenger/TinyASR/resolve/688bb321efd4609a4ff1378647faba0a6ce4e48e/models/bg-sr-hr-bs-sl-mk.tzf.gz",
            bytes: 36792910,
            sha256: "5a0818f88129b4ca15a6e5684901329a056661d9b8b8025d69ac8bb242d9d189",
        },
        languages: &["bg", "sr", "sr-Latn", "hr", "bs", "sl", "mk"],
    },
    Pack {
        id: "bn",
        asset: CompressedAsset {
            file: "bn.tzf",
            url: "https://huggingface.co/TelegramMessenger/TinyASR/resolve/688bb321efd4609a4ff1378647faba0a6ce4e48e/models/bn.tzf.gz",
            bytes: 35834382,
            sha256: "acf676cdf33b97072f83224a5af7af105f1a4d86d7e448b6a4afc5d387cba791",
        },
        languages: &["bn"],
    },
    Pack {
        id: "el",
        asset: CompressedAsset {
            file: "el.tzf",
            url: "https://huggingface.co/TelegramMessenger/TinyASR/resolve/688bb321efd4609a4ff1378647faba0a6ce4e48e/models/el.tzf.gz",
            bytes: 35845004,
            sha256: "d3f8672c1908d2bcc34c92ee33b32ea89deea0c0e94559b923d5b4a7f3cc2361",
        },
        languages: &["el"],
    },
    Pack {
        id: "en-es-it-pt",
        asset: CompressedAsset {
            file: "en-es-it-pt.tzf",
            url: "https://huggingface.co/TelegramMessenger/TinyASR/resolve/688bb321efd4609a4ff1378647faba0a6ce4e48e/models/en-es-it-pt.tzf.gz",
            bytes: 32201841,
            sha256: "7f2dcfcf16abd076769291aff538afa48ae08697c1ec69b90c7b9896f28b2e20",
        },
        languages: &["es", "it", "pt"],
    },
    Pack {
        id: "en-km",
        asset: CompressedAsset {
            file: "en-km.tzf",
            url: "https://huggingface.co/TelegramMessenger/TinyASR/resolve/688bb321efd4609a4ff1378647faba0a6ce4e48e/models/en-km.tzf.gz",
            bytes: 30127841,
            sha256: "3c967ecf85208ef859f8610084df306b844f01a82f072aeda1413f960774d590",
        },
        languages: &["km"],
    },
    Pack {
        id: "en-ru-uk",
        asset: CompressedAsset {
            file: "en-ru-uk.tzf",
            url: "https://huggingface.co/TelegramMessenger/TinyASR/resolve/688bb321efd4609a4ff1378647faba0a6ce4e48e/models/en-ru-uk.tzf.gz",
            bytes: 33400935,
            sha256: "5215d4e6c90b9c119f1267862d83833ba5b6ea9c28c5df4ebefe4265e26f2f53",
        },
        languages: &["en", "ru", "uk"],
    },
    Pack {
        id: "fa",
        asset: CompressedAsset {
            file: "fa.tzf",
            url: "https://huggingface.co/TelegramMessenger/TinyASR/resolve/688bb321efd4609a4ff1378647faba0a6ce4e48e/models/fa.tzf.gz",
            bytes: 35815690,
            sha256: "88dce8f9af55e337f325834222808017fe5764a35e5a8ac52375b4779808e71f",
        },
        languages: &["fa"],
    },
    Pack {
        id: "fr-de",
        asset: CompressedAsset {
            file: "fr-de.tzf",
            url: "https://huggingface.co/TelegramMessenger/TinyASR/resolve/688bb321efd4609a4ff1378647faba0a6ce4e48e/models/fr-de.tzf.gz",
            bytes: 32274593,
            sha256: "bad824503ae2250abab9004e36e863746e540209e01200a2294314e185a6b226",
        },
        languages: &["fr", "de"],
    },
    Pack {
        id: "gu-bn-pa-si-or-as",
        asset: CompressedAsset {
            file: "gu-bn-pa-si-or-as.tzf",
            url: "https://huggingface.co/TelegramMessenger/TinyASR/resolve/688bb321efd4609a4ff1378647faba0a6ce4e48e/models/gu-bn-pa-si-or-as.tzf.gz",
            bytes: 38290793,
            sha256: "5199fb8981ed019731d7baa1b078043607814b9c10ee76f0ef741a4583d9c83d",
        },
        languages: &["gu", "pa", "si", "or", "as"],
    },
    Pack {
        id: "he",
        asset: CompressedAsset {
            file: "he.tzf",
            url: "https://huggingface.co/TelegramMessenger/TinyASR/resolve/688bb321efd4609a4ff1378647faba0a6ce4e48e/models/he.tzf.gz",
            bytes: 37799563,
            sha256: "dcda824d137c690816796803af6dfccaab82beb3a1d9387e446803b12aa2d365",
        },
        languages: &["he"],
    },
    Pack {
        id: "hi-mr-ur",
        asset: CompressedAsset {
            file: "hi-mr-ur.tzf",
            url: "https://huggingface.co/TelegramMessenger/TinyASR/resolve/688bb321efd4609a4ff1378647faba0a6ce4e48e/models/hi-mr-ur.tzf.gz",
            bytes: 31845582,
            sha256: "e3e961db0dfb0fc7508b70015280a1e7aae97d5a458840ca08b7d475e59a94ed",
        },
        languages: &["hi", "hi-Deva", "mr", "mr-Deva", "ur"],
    },
    Pack {
        id: "hu-fi-et",
        asset: CompressedAsset {
            file: "hu-fi-et.tzf",
            url: "https://huggingface.co/TelegramMessenger/TinyASR/resolve/688bb321efd4609a4ff1378647faba0a6ce4e48e/models/hu-fi-et.tzf.gz",
            bytes: 37774766,
            sha256: "1a9748a89206e1dd0d34111d36e9c26e6ce81118da9258287601adcaaebca353",
        },
        languages: &["hu", "fi", "et"],
    },
    Pack {
        id: "id-ms",
        asset: CompressedAsset {
            file: "id-ms.tzf",
            url: "https://huggingface.co/TelegramMessenger/TinyASR/resolve/688bb321efd4609a4ff1378647faba0a6ce4e48e/models/id-ms.tzf.gz",
            bytes: 31307736,
            sha256: "5f4dc3a9a59b4ffbac3dfcef3cbd487c1859cb3967f38c1400e7a85230ae7eac",
        },
        languages: &["id", "ms"],
    },
    Pack {
        id: "ja",
        asset: CompressedAsset {
            file: "ja.tzf",
            url: "https://huggingface.co/TelegramMessenger/TinyASR/resolve/688bb321efd4609a4ff1378647faba0a6ce4e48e/models/ja.tzf.gz",
            bytes: 38764152,
            sha256: "a45ae9ceefd835f445129186d305162ee40a2c7603b2c8bd762e4a51cbb303d7",
        },
        languages: &["ja", "ja-Hira", "ja-Kana"],
    },
    Pack {
        id: "ka-hy",
        asset: CompressedAsset {
            file: "ka-hy.tzf",
            url: "https://huggingface.co/TelegramMessenger/TinyASR/resolve/688bb321efd4609a4ff1378647faba0a6ce4e48e/models/ka-hy.tzf.gz",
            bytes: 36813389,
            sha256: "28977ea8f4dae34968e1bc8f717dc8c34773fdbad97e5991c4fa369e22e5d73b",
        },
        languages: &["ka", "hy"],
    },
    Pack {
        id: "kk-ky",
        asset: CompressedAsset {
            file: "kk-ky.tzf",
            url: "https://huggingface.co/TelegramMessenger/TinyASR/resolve/688bb321efd4609a4ff1378647faba0a6ce4e48e/models/kk-ky.tzf.gz",
            bytes: 37766858,
            sha256: "9af0bc3bb49824d7c5e02a9f81118b19d5d8984af75479a8ab18e8e0ccc7bd12",
        },
        languages: &["kk", "ky"],
    },
    Pack {
        id: "ko",
        asset: CompressedAsset {
            file: "ko.tzf",
            url: "https://huggingface.co/TelegramMessenger/TinyASR/resolve/688bb321efd4609a4ff1378647faba0a6ce4e48e/models/ko.tzf.gz",
            bytes: 37771646,
            sha256: "90628502ceb88b0d06f7d47a0d01f2a2c5be7ff5df940050c8a58837396a24f0",
        },
        languages: &["ko"],
    },
    Pack {
        id: "ku",
        asset: CompressedAsset {
            file: "ku.tzf",
            url: "https://huggingface.co/TelegramMessenger/TinyASR/resolve/688bb321efd4609a4ff1378647faba0a6ce4e48e/models/ku.tzf.gz",
            bytes: 36787158,
            sha256: "142e1985f19571e75761fecd7d40d27d67f6c21090e4245cdebbb28205b08ae8",
        },
        languages: &["ku-Kurmanji", "ku-Sorani"],
    },
    Pack {
        id: "lt-lv",
        asset: CompressedAsset {
            file: "lt-lv.tzf",
            url: "https://huggingface.co/TelegramMessenger/TinyASR/resolve/688bb321efd4609a4ff1378647faba0a6ce4e48e/models/lt-lv.tzf.gz",
            bytes: 36807639,
            sha256: "908d833e27a77289c20ff114b9567e45836d33eb7b79af037df649906b7d6991",
        },
        languages: &["lt", "lv"],
    },
    Pack {
        id: "mn",
        asset: CompressedAsset {
            file: "mn.tzf",
            url: "https://huggingface.co/TelegramMessenger/TinyASR/resolve/688bb321efd4609a4ff1378647faba0a6ce4e48e/models/mn.tzf.gz",
            bytes: 36715471,
            sha256: "4ad0c074a4996f2e7de27a96504b5967fb53dc218b1c701c7c7b34d87f50f295",
        },
        languages: &["mn"],
    },
    Pack {
        id: "my",
        asset: CompressedAsset {
            file: "my.tzf",
            url: "https://huggingface.co/TelegramMessenger/TinyASR/resolve/688bb321efd4609a4ff1378647faba0a6ce4e48e/models/my.tzf.gz",
            bytes: 35838550,
            sha256: "d0deec7b8c745e5f66424c3b98e745d300b0c5f881372a040216dfcbdffda7ce",
        },
        languages: &["my"],
    },
    Pack {
        id: "nl-sv-no-da-is-af",
        asset: CompressedAsset {
            file: "nl-sv-no-da-is-af.tzf",
            url: "https://huggingface.co/TelegramMessenger/TinyASR/resolve/688bb321efd4609a4ff1378647faba0a6ce4e48e/models/nl-sv-no-da-is-af.tzf.gz",
            bytes: 38278216,
            sha256: "f3953e13b986071c11fc333ae6d9ca973fc0a67e9364fb5203e4ac7082e8d234",
        },
        languages: &["nl", "sv", "no-Bokmål", "no-Nynorsk", "da", "is", "af"],
    },
    Pack {
        id: "pl-cs-sk",
        asset: CompressedAsset {
            file: "pl-cs-sk.tzf",
            url: "https://huggingface.co/TelegramMessenger/TinyASR/resolve/688bb321efd4609a4ff1378647faba0a6ce4e48e/models/pl-cs-sk.tzf.gz",
            bytes: 31813763,
            sha256: "66ecf9a7b787e9dc77e8b1eb56357e38f309101ea8c531825b34961f8da891fd",
        },
        languages: &["pl", "cs", "sk"],
    },
    Pack {
        id: "ro-sq",
        asset: CompressedAsset {
            file: "ro-sq.tzf",
            url: "https://huggingface.co/TelegramMessenger/TinyASR/resolve/688bb321efd4609a4ff1378647faba0a6ce4e48e/models/ro-sq.tzf.gz",
            bytes: 36809390,
            sha256: "3ded1e7a2330cf38ebabbf1521d90f91ab6f3c32fbf01be009910fc190546d91",
        },
        languages: &["ro", "sq"],
    },
    Pack {
        id: "ta-te-kn-ml",
        asset: CompressedAsset {
            file: "ta-te-kn-ml.tzf",
            url: "https://huggingface.co/TelegramMessenger/TinyASR/resolve/688bb321efd4609a4ff1378647faba0a6ce4e48e/models/ta-te-kn-ml.tzf.gz",
            bytes: 38749394,
            sha256: "650a602c38c3472f0edc7aed79419fa059dc1b8887dc2e49e2333503add04853",
        },
        languages: &["ta", "te", "kn", "ml"],
    },
    Pack {
        id: "tg",
        asset: CompressedAsset {
            file: "tg.tzf",
            url: "https://huggingface.co/TelegramMessenger/TinyASR/resolve/688bb321efd4609a4ff1378647faba0a6ce4e48e/models/tg.tzf.gz",
            bytes: 36742394,
            sha256: "362f72d70df36b7c7dfeb78b440165d2c3035468dcb39eed0997aa371ebe2f69",
        },
        languages: &["tg"],
    },
    Pack {
        id: "th-lo",
        asset: CompressedAsset {
            file: "th-lo.tzf",
            url: "https://huggingface.co/TelegramMessenger/TinyASR/resolve/688bb321efd4609a4ff1378647faba0a6ce4e48e/models/th-lo.tzf.gz",
            bytes: 36804870,
            sha256: "0293cfe94a3a344c308365e348570427d6436f7bcc737da961d69eedc4c2b7d8",
        },
        languages: &["th", "lo"],
    },
    Pack {
        id: "tk",
        asset: CompressedAsset {
            file: "tk.tzf",
            url: "https://huggingface.co/TelegramMessenger/TinyASR/resolve/688bb321efd4609a4ff1378647faba0a6ce4e48e/models/tk.tzf.gz",
            bytes: 36778359,
            sha256: "17c8a03f92f6a80f3d20536fea81b685b8fe801f7b2226c767cf0f27fb27c967",
        },
        languages: &["tk"],
    },
    Pack {
        id: "tr-az",
        asset: CompressedAsset {
            file: "tr-az.tzf",
            url: "https://huggingface.co/TelegramMessenger/TinyASR/resolve/688bb321efd4609a4ff1378647faba0a6ce4e48e/models/tr-az.tzf.gz",
            bytes: 31313496,
            sha256: "8c24de3262e4615cb0734a32be7ebf9e48eaddf60d9a9bfd4f95d16bb0691a78",
        },
        languages: &["tr", "az"],
    },
    Pack {
        id: "tt-ba",
        asset: CompressedAsset {
            file: "tt-ba.tzf",
            url: "https://huggingface.co/TelegramMessenger/TinyASR/resolve/688bb321efd4609a4ff1378647faba0a6ce4e48e/models/tt-ba.tzf.gz",
            bytes: 37754681,
            sha256: "3417ec872ce7cd9fff0935534a01d788d05b66d5c3e1b6c84f2b46d020442052",
        },
        languages: &["tt", "ba"],
    },
    Pack {
        id: "uz",
        asset: CompressedAsset {
            file: "uz.tzf",
            url: "https://huggingface.co/TelegramMessenger/TinyASR/resolve/688bb321efd4609a4ff1378647faba0a6ce4e48e/models/uz.tzf.gz",
            bytes: 34192838,
            sha256: "28593eb4d94907077162a508c3953913e25ee1ae7e1c49888812e86e4a955546",
        },
        languages: &["uz-Latn", "uz-Latin-Russian", "uz-Cyrl"],
    },
    Pack {
        id: "vi",
        asset: CompressedAsset {
            file: "vi.tzf",
            url: "https://huggingface.co/TelegramMessenger/TinyASR/resolve/688bb321efd4609a4ff1378647faba0a6ce4e48e/models/vi.tzf.gz",
            bytes: 36794068,
            sha256: "57435cb0ccc03aabd571b15fe550dcb5474f7abc75d4e7f541aaa7d5cf6d25fe",
        },
        languages: &["vi"],
    },
    Pack {
        id: "yue",
        asset: CompressedAsset {
            file: "yue.tzf",
            url: "https://huggingface.co/TelegramMessenger/TinyASR/resolve/688bb321efd4609a4ff1378647faba0a6ce4e48e/models/yue.tzf.gz",
            bytes: 39728127,
            sha256: "8e7cce5aed5c546930259bb7f0eb5073b72194c2a403775b5b30e00c32fec29e",
        },
        languages: &["yue"],
    },
    Pack {
        id: "zh",
        asset: CompressedAsset {
            file: "zh.tzf",
            url: "https://huggingface.co/TelegramMessenger/TinyASR/resolve/688bb321efd4609a4ff1378647faba0a6ce4e48e/models/zh.tzf.gz",
            bytes: 37248428,
            sha256: "533cd1ccf30fc6f4e0308dfa81f80f0323bacc51a927c1850a24e7a8e176bb59",
        },
        languages: &["zh-Hans", "zh-Hant"],
    },
];

/// Requested primary languages plus Russian/Ukrainian from the shared English pack.
/// Chinese exposes both supported script codes.
pub const RECOMMENDED: &[(&str, &[&str])] = &[
    ("English", &["en"]),
    ("Chinese", &["zh-Hans", "zh-Hant"]),
    ("Vietnamese", &["vi"]),
    ("Russian", &["ru"]),
    ("Ukrainian", &["uk"]),
];

pub fn pack_for_language(code: &str) -> Option<&'static Pack> {
    PACKS.iter().find(|pack| {
        pack.languages
            .iter()
            .any(|candidate| candidate.eq_ignore_ascii_case(code))
    })
}

/// Normalize legacy regional locales to one exact manifest code. Plain base languages select
/// the first routed variant, except Chinese regional locales select the matching script.
pub fn normalize_language_code(code: &str) -> Option<&'static str> {
    let code = code.trim().replace('_', "-");
    match code.to_ascii_lowercase().as_str() {
        "zh-cn" | "zh-hans-cn" | "zh-hans" => return Some("zh-Hans"),
        "zh-tw" | "zh-hant-tw" | "zh-hant" => return Some("zh-Hant"),
        _ => {}
    }
    for pack in PACKS {
        if let Some(found) = pack
            .languages
            .iter()
            .find(|candidate| candidate.eq_ignore_ascii_case(&code))
        {
            return Some(found);
        }
    }
    let base = code.split('-').next().unwrap_or_default();
    PACKS
        .iter()
        .flat_map(|pack| pack.languages.iter().copied())
        .find(|candidate| {
            candidate
                .split(['-', '_'])
                .next()
                .is_some_and(|part| part.eq_ignore_ascii_case(base))
        })
}

pub fn is_recommended(code: &str) -> bool {
    RECOMMENDED.iter().any(|(_, codes)| {
        codes
            .iter()
            .any(|candidate| candidate.eq_ignore_ascii_case(code))
    })
}

#[cfg(test)]
mod tests {
    use super::{
        HF_REVISION, PACKS, RECOMMENDED, VAD, normalize_language_code, pack_for_language,
    };
    use std::collections::BTreeSet;

    #[test]
    fn pinned_catalog_has_all_94_unique_codes_and_37_packs() {
        assert_eq!(PACKS.len(), 37);
        let codes: Vec<_> = PACKS
            .iter()
            .flat_map(|pack| pack.languages.iter().copied())
            .collect();
        assert_eq!(codes.len(), 94);
        assert_eq!(codes.iter().copied().collect::<BTreeSet<_>>().len(), 94);
    }

    #[test]
    fn recommended_five_groups_use_only_three_packs() {
        assert_eq!(RECOMMENDED.len(), 5);
        let codes = RECOMMENDED
            .iter()
            .flat_map(|(_, codes)| codes.iter().copied())
            .collect::<Vec<_>>();
        assert_eq!(codes, ["en", "zh-Hans", "zh-Hant", "vi", "ru", "uk"]);
        let pack_ids = codes
            .iter()
            .map(|code| pack_for_language(code).unwrap().id)
            .collect::<BTreeSet<_>>();
        assert_eq!(pack_ids, ["en-ru-uk", "vi", "zh"].into_iter().collect());
    }

    #[test]
    fn legacy_locales_resolve_to_one_supported_language_code() {
        assert_eq!(normalize_language_code("en-US"), Some("en"));
        assert_eq!(normalize_language_code("zh-CN"), Some("zh-Hans"));
        assert_eq!(normalize_language_code("zh_TW"), Some("zh-Hant"));
        assert_eq!(normalize_language_code("uz"), Some("uz-Latn"));
        assert_eq!(normalize_language_code("unsupported"), None);
    }

    #[test]
    fn every_language_code_resolves_to_a_pinned_asset() {
        for pack in PACKS {
            assert!(pack.asset.url.contains(HF_REVISION));
            assert!(pack.asset.bytes > 0);
            assert_eq!(pack.asset.sha256.len(), 64);
            for code in pack.languages {
                let resolved = pack_for_language(code).expect("manifest code is selectable");
                assert_eq!(resolved.id, pack.id);
            }
        }
        assert!(VAD.url.contains(HF_REVISION));
    }
}
