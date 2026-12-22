//! Languages by name, and which speech model Settings recommends for the
//! user's, from what the catalog (`speech_models`) says each was measured at.

use crate::locale::language_code;
pub use crate::speech_models::ModelFamily;

const ENDONYMS: &[(&str, &str)] = &[
    ("af", "Afrikaans"),
    ("am", "አማርኛ"),
    ("ar", "العربية"),
    ("as", "অসমীয়া"),
    ("az", "Azərbaycan"),
    ("ba", "Башҡорт"),
    ("be", "Беларуская"),
    ("bg", "Български"),
    ("bn", "বাংলা"),
    ("bo", "བོད་སྐད་"),
    ("br", "Brezhoneg"),
    ("bs", "Bosanski"),
    ("ca", "Català"),
    ("cs", "Čeština"),
    ("cy", "Cymraeg"),
    ("da", "Dansk"),
    ("de", "Deutsch"),
    ("el", "Ελληνικά"),
    ("en", "English"),
    ("es", "Español"),
    ("et", "Eesti"),
    ("eu", "Euskara"),
    ("fa", "فارسی"),
    ("fi", "Suomi"),
    ("fo", "Føroyskt"),
    ("fr", "Français"),
    ("ga", "Gaeilge"),
    ("gl", "Galego"),
    ("gu", "ગુજરાતી"),
    ("ha", "Hausa"),
    ("haw", "ʻŌlelo Hawaiʻi"),
    ("he", "עברית"),
    ("hi", "हिन्दी"),
    ("hr", "Hrvatski"),
    ("ht", "Kreyòl ayisyen"),
    ("hu", "Magyar"),
    ("hy", "Հայերեն"),
    ("id", "Bahasa Indonesia"),
    ("is", "Íslenska"),
    ("it", "Italiano"),
    ("ja", "日本語"),
    ("jv", "Basa Jawa"),
    ("ka", "ქართული"),
    ("kk", "Қазақ тілі"),
    ("km", "ខ្មែរ"),
    ("kn", "ಕನ್ನಡ"),
    ("ko", "한국어"),
    ("la", "Latina"),
    ("lb", "Lëtzebuergesch"),
    ("ln", "Lingála"),
    ("lo", "ລາວ"),
    ("lt", "Lietuvių"),
    ("lv", "Latviešu"),
    ("mg", "Malagasy"),
    ("mi", "Māori"),
    ("mk", "Македонски"),
    ("ml", "മലയാളം"),
    ("mn", "Монгол"),
    ("mr", "मराठी"),
    ("ms", "Bahasa Melayu"),
    ("mt", "Malti"),
    ("my", "မြန်မာ"),
    ("ne", "नेपाली"),
    ("nl", "Nederlands"),
    ("nn", "Nynorsk"),
    ("no", "Norsk"),
    ("oc", "Occitan"),
    ("pa", "ਪੰਜਾਬੀ"),
    ("pl", "Polski"),
    ("ps", "پښتو"),
    ("pt", "Português"),
    ("ro", "Română"),
    ("ru", "Русский"),
    ("sa", "संस्कृतम्"),
    ("sd", "سنڌي"),
    ("si", "සිංහල"),
    ("sk", "Slovenčina"),
    ("sl", "Slovenščina"),
    ("sn", "ChiShona"),
    ("so", "Soomaali"),
    ("sq", "Shqip"),
    ("sr", "Српски"),
    ("su", "Basa Sunda"),
    ("sv", "Svenska"),
    ("sw", "Kiswahili"),
    ("ta", "தமிழ்"),
    ("te", "తెలుగు"),
    ("tg", "Тоҷикӣ"),
    ("th", "ไทย"),
    ("tk", "Türkmen"),
    ("tl", "Tagalog"),
    ("tr", "Türkçe"),
    ("tt", "Татар"),
    ("uk", "Українська"),
    ("ur", "اردو"),
    ("uz", "Oʻzbek"),
    ("vi", "Tiếng Việt"),
    ("yi", "ייִדיש"),
    ("yo", "Yorùbá"),
    ("yue", "粵語"),
    ("zh", "中文"),
];

/// `language`'s name in itself, capitalised as a language chooser lists it.
pub fn endonym(language: &str) -> Option<&'static str> {
    ENDONYMS
        .iter()
        .find(|(code, _)| *code == language)
        .map(|(_, name)| *name)
}

/// The spoken language: the stored setting, else the desktop's language
/// from `names` (locale names in preference order, as
/// `g_get_language_names()` lists them), else English.
pub fn resolve_spoken<S: AsRef<str>>(stored: Option<&str>, names: &[S]) -> String {
    stored
        .filter(|language| !language.is_empty())
        .map(str::to_owned)
        .or_else(|| user_language(names))
        .unwrap_or_else(|| "en".to_owned())
}

/// Locale language codes the model cards spell otherwise: glibc's Bokmål
/// and Filipino, and the pre-1989 ISO codes some locale aliases still use.
const ALIASES: &[(&str, &str)] = &[
    ("nb", "no"),
    ("fil", "tl"),
    ("iw", "he"),
    ("in", "id"),
    ("ji", "yi"),
];

/// The bare code of the most preferred language, the one the recommendation
/// is for, spelled as the model cards spell it.
pub fn user_language<S: AsRef<str>>(preferred: &[S]) -> Option<String> {
    let language = preferred
        .iter()
        .find_map(|locale| language_code(locale.as_ref()))?;
    Some(
        ALIASES
            .iter()
            .find(|(alias, _)| *alias == language)
            .map_or(language, |(_, code)| (*code).to_owned()),
    )
}

/// The family to recommend for `preferred` languages, most preferred first,
/// out of every family Myna knows.
pub fn recommend<S: AsRef<str>>(preferred: &[S]) -> ModelFamily {
    let all = ModelFamily::all();
    #[expect(clippy::indexing_slicing, reason = "the catalog is never empty")]
    recommend_among(preferred, all).unwrap_or(all[0])
}

/// The family among `candidates` to recommend for `preferred` languages,
/// or `None` when no candidate can transcribe the most preferred one.
/// Settings passes the installed families to choose among what is there.
///
/// Only the first language decides: the rest are fallbacks the user settled
/// for, and a Welsh speaker listing English after Welsh still speaks Welsh.
pub fn recommend_among<S: AsRef<str>>(
    preferred: &[S],
    candidates: &[ModelFamily],
) -> Option<ModelFamily> {
    let language = user_language(preferred);
    let candidates = || candidates.iter().copied();
    let measured = language.as_deref().and_then(|language| {
        candidates()
            .filter_map(|family| Some((family, *family.error_rates.get(language)?)))
            .min_by(|(_, a), (_, b)| a.total_cmp(b))
            .map(|(family, _)| family)
    });
    // Unmeasured, the fallback covers the most; past it, any candidate whose
    // card lists the language beats recommending nothing.
    measured
        .or_else(|| candidates().find(|family| family.fallback))
        .or_else(|| {
            let language = language?;
            candidates().find(|family| family.languages().contains(&language.as_str()))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn family(name: &str) -> ModelFamily {
        ModelFamily::from_id(&format!("myna-{name}")).unwrap()
    }

    /// The names `g_get_language_names()` lists for `locale`.
    fn names(locale: &str) -> Vec<String> {
        let bare = locale.split(['_', '.']).next().unwrap().to_owned();
        let region = locale.split('.').next().unwrap().to_owned();
        let mut names = vec![locale.to_owned(), region.clone()];
        if let Some(codeset) = locale.split_once('.').map(|(_, c)| c) {
            names.push(format!("{bare}.{codeset}"));
        }
        names.push(bare);
        names.push("C".to_owned());
        names.dedup();
        names
    }

    #[test]
    fn unset_spoken_language_is_the_desktops() {
        for (locale, language) in [
            ("fr_FR.UTF-8", "fr"),
            ("fa_IR.UTF-8", "fa"),
            ("zh_CN.UTF-8", "zh"),
            ("en_GB.UTF-8", "en"),
        ] {
            let names = names(locale);
            assert_eq!(resolve_spoken(None, &names), language, "{locale}");
            assert_eq!(resolve_spoken(Some(""), &names), language, "{locale}");
        }
    }

    #[test]
    fn a_stored_spoken_language_beats_the_desktops() {
        let names = names("fr_FR.UTF-8");
        assert_eq!(resolve_spoken(Some("de"), &names), "de");
    }

    #[test]
    fn language_lists_take_the_first_language_and_the_c_locale_is_english() {
        // `LANGUAGE=fa:fr` reaches glib as the expanded list, fa first.
        assert_eq!(resolve_spoken(None, &["fa", "fa.UTF-8", "fr", "C"]), "fa");
        assert_eq!(resolve_spoken(None, &["zh_CN", "zh", "C"]), "zh");
        for c in [["C"], ["POSIX"], ["C.UTF-8"]] {
            assert_eq!(resolve_spoken(None, &c), "en");
        }
        let empty: &[&str] = &[];
        assert_eq!(resolve_spoken(None, empty), "en");
        assert_eq!(resolve_spoken(None, &["nb_NO.UTF-8"]), "no");
    }

    #[test]
    fn whisper_funasr_and_nemotron_take_the_spoken_language() {
        let takers: Vec<ModelFamily> = ModelFamily::all()
            .iter()
            .copied()
            .filter(|family| family.takes_spoken_language)
            .collect();
        assert_eq!(
            takers,
            [family("whisper"), family("funasr"), family("nemotron")]
        );
    }

    #[test]
    fn european_languages_go_to_parakeet_whatever_the_region() {
        for locale in [
            "pt_BR",
            "pt_PT",
            "de_CH.UTF-8",
            "en_US",
            "en_GB.UTF-8",
            "fr_CA",
            "uk_UA",
        ] {
            assert_eq!(recommend(&[locale]), family("parakeet"), "{locale}");
        }
    }

    #[test]
    fn chinese_japanese_and_korean_go_to_funasr_whatever_the_region() {
        for locale in [
            "zh_CN.UTF-8",
            "zh_TW",
            "zh_HK",
            "zh_SG",
            "ja_JP",
            "ko_KR.UTF-8",
            "yue",
        ] {
            assert_eq!(recommend(&[locale]), family("funasr"), "{locale}");
        }
    }

    #[test]
    fn a_language_no_card_measures_falls_back_to_whisper() {
        for locale in ["sr_RS", "cy_GB", "ar_EG.UTF-8", "tr_TR", "xx"] {
            assert_eq!(recommend(&[locale]), family("whisper"), "{locale}");
        }
    }

    #[test]
    fn hindi_goes_to_indicconformer_and_to_whisper_without_it() {
        assert_eq!(recommend(&["hi_IN"]), family("indicconformer"));
        assert_eq!(
            recommend(&["hi_IN.UTF-8", "en_IN"]),
            family("indicconformer")
        );
        assert_eq!(
            recommend_among(&["hi_IN"], &[family("parakeet"), family("whisper")]),
            Some(family("whisper"))
        );
        assert_eq!(
            recommend_among(&["en_IN"], &[family("indicconformer")]),
            None
        );
    }

    #[test]
    fn nothing_to_go_on_falls_back_to_whisper() {
        assert_eq!(recommend::<&str>(&[]), family("whisper"));
        assert_eq!(recommend(&["C", "POSIX", ""]), family("whisper"));
    }

    #[test]
    fn only_the_most_preferred_language_decides() {
        assert_eq!(recommend(&["cy_GB", "en_GB", "en"]), family("whisper"));
        assert_eq!(recommend(&["ja_JP", "en"]), family("funasr"));
        assert_eq!(recommend(&["en_GB", "ja"]), family("parakeet"));
    }

    #[test]
    fn locale_names_that_are_not_languages_are_skipped() {
        assert_eq!(recommend(&["C", "ja_JP"]), family("funasr"));
        assert_eq!(recommend(&["POSIX", "C.UTF-8", "de"]), family("parakeet"));
    }

    #[test]
    fn the_lowest_error_rate_breaks_a_tie_between_candidates() {
        assert_eq!(
            recommend_among(&["ko"], &[family("funasr"), family("whisper")]),
            Some(family("funasr"))
        );
        assert_eq!(
            recommend_among(&["en_US"], ModelFamily::all()),
            Some(family("parakeet"))
        );
        assert_eq!(
            recommend_among(&["ko"], &[family("whisper"), family("funasr")]),
            Some(family("funasr"))
        );
    }

    #[test]
    fn without_the_best_family_the_next_measured_one_wins() {
        assert_eq!(
            recommend_among(&["zh_TW"], &[family("whisper")]),
            Some(family("whisper"))
        );
        assert_eq!(
            recommend_among(&["de"], &[family("funasr"), family("whisper")]),
            Some(family("whisper"))
        );
    }

    #[test]
    fn among_the_installed_the_best_measured_one_is_recommended() {
        for locale in ["zh_CN", "ja_JP", "ko_KR", "yue"] {
            assert_eq!(
                recommend_among(&[locale], &[family("parakeet"), family("whisper")]),
                Some(family("whisper")),
                "{locale}"
            );
            assert_eq!(
                recommend_among(
                    &[locale],
                    &[family("parakeet"), family("whisper"), family("funasr")]
                ),
                Some(family("funasr")),
                "{locale}"
            );
        }
        assert_eq!(
            recommend_among(&["de_DE"], &[family("whisper")]),
            Some(family("whisper"))
        );
    }

    #[test]
    fn funasr_is_never_recommended_for_english() {
        assert_eq!(
            recommend_among(&["en"], &[family("whisper"), family("funasr")]),
            Some(family("whisper"))
        );
        assert_eq!(
            recommend_among(&["en"], &[family("funasr"), family("whisper")]),
            Some(family("whisper"))
        );
        assert_eq!(recommend_among(&["en"], &[family("funasr")]), None);
        assert!(!family("funasr").languages().contains(&"en"));
    }

    #[test]
    fn no_candidate_for_the_language_recommends_nothing() {
        assert_eq!(recommend_among(&["de"], &[family("funasr")]), None);
        assert_eq!(recommend_among(&["ja"], &[family("parakeet")]), None);
        assert_eq!(recommend_among(&["en"], &[]), None);
        assert_eq!(recommend_among::<&str>(&[], &[family("parakeet")]), None);
        assert_eq!(
            recommend_among::<&str>(&[], &[family("parakeet"), family("whisper")]),
            Some(family("whisper"))
        );
    }

    #[test]
    fn every_measured_language_is_a_bare_lowercase_code() {
        for (language, rate) in ModelFamily::all().iter().flat_map(|f| &f.error_rates) {
            assert_eq!(language_code(language).as_deref(), Some(*language));
            assert!((0.0..100.0).contains(rate));
        }
    }

    #[test]
    fn each_family_covers_what_its_card_lists() {
        assert_eq!(family("parakeet").languages().len(), 25);
        assert_eq!(family("funasr").languages(), ["zh", "yue", "ja", "ko"]);
        assert_eq!(family("whisper").languages().len(), 99);
        assert_eq!(family("indicconformer").languages(), ["hi"]);
        for family in [
            family("parakeet"),
            family("funasr"),
            family("indicconformer"),
        ] {
            let mut measured: Vec<&str> = family.error_rates.keys().copied().collect();
            let mut covered = family.languages().to_vec();
            measured.sort_unstable();
            covered.sort_unstable();
            assert_eq!(covered, measured, "{family:?}");
        }
    }

    #[test]
    fn every_covered_language_has_one_endonym() {
        for family in ModelFamily::all().iter().copied() {
            let languages = family.languages();
            for (index, language) in languages.iter().enumerate() {
                assert!(endonym(language).is_some(), "{language}");
                assert_eq!(
                    language_code(language).as_deref(),
                    Some(*language),
                    "{language}"
                );
                assert!(
                    !languages[..index].contains(language),
                    "{family:?} lists {language} twice"
                );
            }
        }
        for (index, (language, name)) in ENDONYMS.iter().enumerate() {
            assert!(
                ENDONYMS[..index].iter().all(|(other, _)| other != language),
                "{language}"
            );
            assert_eq!(name.trim(), *name);
            assert_ne!(*name, "");
        }
    }

    #[test]
    fn languages_are_named_in_themselves() {
        assert_eq!(endonym("en"), Some("English"));
        assert_eq!(endonym("de"), Some("Deutsch"));
        assert_eq!(endonym("fr"), Some("Français"));
        assert_eq!(endonym("zh"), Some("中文"));
        assert_eq!(endonym("yue"), Some("粵語"));
        assert_eq!(endonym("ja"), Some("日本語"));
        assert_eq!(endonym("xx"), None);
        assert_eq!(endonym("de_DE"), None, "a bare code, not a locale");
    }

    #[test]
    fn the_user_language_is_the_most_preferred_one_bare() {
        assert_eq!(user_language(&["de_CH.UTF-8", "en"]).as_deref(), Some("de"));
        assert_eq!(user_language(&["C", "zh_TW"]).as_deref(), Some("zh"));
        assert_eq!(user_language(&["C", "POSIX"]), None);
        assert_eq!(user_language::<&str>(&[]), None);
    }

    #[test]
    fn locale_codes_resolve_to_the_code_the_models_list() {
        for (locale, language) in [
            ("nb_NO.UTF-8", "no"),
            ("fil_PH", "tl"),
            ("iw_IL", "he"),
            ("in_ID", "id"),
            ("ji_US", "yi"),
        ] {
            assert_eq!(user_language(&[locale]).as_deref(), Some(language));
            assert!(
                family("whisper").languages().contains(&language),
                "{language}"
            );
        }
        assert_eq!(user_language(&["nn_NO"]).as_deref(), Some("nn"));
    }

    #[test]
    fn families_are_named_by_a_neutral_id_and_read_legacy_snap_names() {
        for family in ModelFamily::all().iter().copied() {
            assert_eq!(
                ModelFamily::from_id(&format!("myna-{}", family.id())),
                Some(family)
            );
        }
        assert_eq!(ModelFamily::from_id("myna-fake-backend"), None);
        assert_eq!(ModelFamily::from_id("parakeet"), Some(family("parakeet")));
        assert_eq!(family("nemotron").id(), "nemotron");
        assert_eq!(family("parakeet").provider_id(), "myna-parakeet");
        assert_eq!(family("funasr").provider_id(), "myna-funasr");
        assert_eq!(family("whisper").provider_id(), "myna-whisper");
        assert_eq!(
            family("indicconformer").provider_id(),
            "myna-indicconformer"
        );
        assert_eq!(family("nemotron").provider_id(), "myna-nemotron");
    }

    #[test]
    fn nemotron_is_a_known_streaming_family_of_35_languages() {
        assert_eq!(
            ModelFamily::from_id("myna-nemotron"),
            Some(family("nemotron"))
        );
        assert!(ModelFamily::all().contains(&family("nemotron")));
        assert_eq!(family("nemotron").languages().len(), 35);
        let streamers: Vec<ModelFamily> = ModelFamily::all()
            .iter()
            .copied()
            .filter(|family| family.streams())
            .collect();
        assert_eq!(
            streamers,
            [
                family("parakeet"),
                family("funasr"),
                family("indicconformer"),
                family("nemotron")
            ]
        );
    }

    #[test]
    fn nemotron_is_never_recommended_over_a_measured_family() {
        for language in family("nemotron").languages() {
            assert_ne!(recommend(&[*language]), family("nemotron"), "{language}");
        }
        for language in [
            "en_US", "de", "ja_JP", "hi_IN", "zh_CN", "cy_GB", "fr", "ko_KR",
        ] {
            assert_eq!(
                recommend_among(
                    &[language],
                    &[
                        family("parakeet"),
                        family("whisper"),
                        family("funasr"),
                        family("indicconformer")
                    ]
                ),
                recommend_among(&[language], ModelFamily::all()),
                "{language}"
            );
        }
    }

    #[test]
    fn dictation_recommendations_are_the_same_with_nemotron_known() {
        for (language, family) in [
            ("en_US", family("parakeet")),
            ("de", family("parakeet")),
            ("pt_BR", family("parakeet")),
            ("ja_JP", family("funasr")),
            ("zh_CN", family("funasr")),
            ("ko_KR", family("funasr")),
            ("hi_IN", family("indicconformer")),
            ("ar", family("whisper")),
            ("he", family("whisper")),
            ("tr", family("whisper")),
            ("cy_GB", family("whisper")),
        ] {
            assert_eq!(recommend(&[language]), family, "{language}");
        }
    }

    #[test]
    fn an_unmeasured_family_that_covers_the_language_beats_nothing() {
        assert_eq!(
            recommend_among(&["ja"], &[family("nemotron")]),
            Some(family("nemotron"))
        );
        assert_eq!(
            recommend_among(&["ja"], &[family("nemotron"), family("whisper")]),
            Some(family("whisper"))
        );
        assert_eq!(
            recommend_among(&["ja"], &[family("nemotron"), family("funasr")]),
            Some(family("funasr"))
        );
        assert_eq!(recommend_among(&["cy"], &[family("nemotron")]), None);
    }
}
