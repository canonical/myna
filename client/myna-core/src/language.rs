//! Which model family transcribes a language best, from the published model
//! cards, and the recommendation Settings shows for the user's language.

use crate::locale::language_code;

/// A backend family Myna knows, whatever its snap currently ships.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ModelFamily {
    Parakeet,
    Whisper,
    FunAsr,
    IndicConformer,
    Nemotron,
}

impl ModelFamily {
    /// Every family, in the order Settings lists them.
    pub const ALL: [ModelFamily; 5] = [
        Self::Parakeet,
        Self::Whisper,
        Self::FunAsr,
        Self::IndicConformer,
        Self::Nemotron,
    ];

    pub fn snap_name(self) -> &'static str {
        match self {
            Self::Parakeet => "myna-parakeet",
            Self::FunAsr => "myna-funasr",
            Self::Whisper => "myna-whisper",
            Self::IndicConformer => "myna-indicconformer",
            Self::Nemotron => "myna-nemotron",
        }
    }

    pub fn from_snap_name(snap_name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|family| family.snap_name() == snap_name)
    }

    /// The languages the family transcribes, as its card lists them, the
    /// most widely spoken first.
    pub fn languages(self) -> &'static [&'static str] {
        match self {
            Self::Parakeet => PARAKEET_LANGUAGES,
            Self::Whisper => WHISPER_LANGUAGES,
            Self::FunAsr => FUNASR_LANGUAGES,
            Self::IndicConformer => INDICCONFORMER_LANGUAGES,
            Self::Nemotron => NEMOTRON_LANGUAGES,
        }
    }

    /// Whether the backend decodes in the spoken-language setting. Parakeet
    /// detects the language itself and ignores it; SenseVoice is told it
    /// when it has it (a short window left to detect is often taken for
    /// English); the multilingual Nemotron takes it as its language prompt.
    pub fn takes_spoken_language(self) -> bool {
        matches!(self, Self::Whisper | Self::FunAsr | Self::Nemotron)
    }

    /// The `streaming` value the family's snap installs with.
    pub fn streams_by_default(self) -> bool {
        matches!(
            self,
            Self::Parakeet | Self::FunAsr | Self::IndicConformer | Self::Nemotron
        )
    }
}

/// The parakeet-tdt-0.6b-v3 card's 25 languages.
const PARAKEET_LANGUAGES: &[&str] = &[
    "en", "de", "fr", "es", "it", "pt", "ru", "pl", "uk", "nl", "ro", "cs", "el", "hu", "sv", "bg",
    "da", "fi", "sk", "hr", "lt", "sl", "lv", "et", "mt",
];

/// The nemotron-3.5-asr-streaming-0.6b card's 35 languages, in its order;
/// myna-nemotron's English model covers the first.
const NEMOTRON_LANGUAGES: &[&str] = &[
    "en", "es", "de", "fr", "it", "ar", "ja", "ko", "pt", "ru", "hi", "zh", "vi", "he", "nl", "cs",
    "da", "pl", "no", "sv", "th", "tr", "bg", "el", "et", "fi", "hr", "hu", "lt", "lv", "ro", "sk",
    "uk", "mt", "sl",
];

/// SenseVoice-Small, the model myna-funasr ships, without English: it
/// garbles it. Chinese speech with English words in it is still Chinese.
const FUNASR_LANGUAGES: &[&str] = &["zh", "yue", "ja", "ko"];

/// The languages myna-indicconformer has a model component for.
const INDICCONFORMER_LANGUAGES: &[&str] = &["hi"];

/// Whisper's 99 languages in its tokenizer's order, which follows the
/// training data. Whisper's own code for Javanese is `jw`; this is ISO `jv`.
const WHISPER_LANGUAGES: &[&str] = &[
    "en", "zh", "de", "es", "ru", "ko", "fr", "ja", "pt", "tr", "pl", "ca", "nl", "ar", "sv", "it",
    "id", "hi", "fi", "vi", "he", "uk", "el", "ms", "cs", "ro", "da", "hu", "ta", "no", "th", "ur",
    "hr", "bg", "lt", "la", "mi", "ml", "cy", "sk", "te", "fa", "lv", "bn", "sr", "az", "sl", "kn",
    "et", "mk", "br", "eu", "is", "hy", "ne", "mn", "bs", "kk", "sq", "sw", "gl", "mr", "pa", "si",
    "km", "sn", "yo", "so", "af", "oc", "ka", "be", "tg", "sd", "gu", "am", "yi", "lo", "uz", "fo",
    "ht", "ps", "tk", "nn", "mt", "sa", "lb", "my", "bo", "tl", "mg", "as", "tt", "haw", "ln",
    "ha", "ba", "jv", "su",
];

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

/// `resolve_spoken` against the running session's locale, which the daemon
/// and Settings both read the same way gettext does (`LANGUAGE`, `LC_ALL`,
/// `LC_MESSAGES`, `LANG`).
pub fn spoken(stored: Option<&str>) -> String {
    resolve_spoken(stored, &system_language_names())
}

fn system_language_names() -> Vec<String> {
    gio::glib::language_names()
        .into_iter()
        .map(String::from)
        .collect()
}

/// The type of text dictated in `language`, for routing it through text
/// steps. Speech models write Chinese in whichever script they like, so its
/// script is `mixed` until something converts it.
pub fn dictated_in<S: AsRef<str>>(language: Option<&str>, names: &[S]) -> crate::text::Tongue {
    let mut tongue = crate::text::Tongue::parse(&resolve_spoken(language, names));
    if ["zh", "yue", "cmn"].contains(&tongue.language.as_str()) && tongue.script.is_none() {
        tongue.script = Some("mixed".into());
    }
    tongue
}

/// `dictated_in` against the running session's locale: unset reads as the
/// desktop's language.
pub fn dictated(language: Option<&str>) -> crate::text::Tongue {
    dictated_in(language, &system_language_names())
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

/// A published error rate (WER or CER, percent) of one family on one
/// language. Rates are ordinal and cross-dataset even within a language, so
/// they only order families; the margin means nothing.
struct Measured {
    language: &'static str,
    family: ModelFamily,
    error_rate: f32,
}

const fn measured(language: &'static str, family: ModelFamily, error_rate: f32) -> Measured {
    Measured {
        language,
        family,
        error_rate,
    }
}

use ModelFamily::{FunAsr, IndicConformer, Parakeet, Whisper};

/// Parakeet: nvidia/parakeet-tdt-0.6b-v3 card, FLEURS WER, its full language
/// list. FunASR: SenseVoice-Small against Whisper-small, Common Voice, from
/// the SenseVoice paper (arXiv 2407.04051) table 6. Hindi: Myna's own runs
/// on the whole FLEURS hi_in test split, IndicConformer as myna-indicconformer
/// ships it against myna-whisper's large-v3-turbo, its most accurate model
/// (server/.kb/model-evaluation.md). Whisper covers every other language
/// unmeasured. Nemotron has no rows: it is offered, never recommended,
/// until it is measured against these on Myna's own corpus.
const TABLE: &[Measured] = &[
    measured("bg", Parakeet, 12.64),
    measured("cs", Parakeet, 11.01),
    measured("da", Parakeet, 18.41),
    measured("de", Parakeet, 5.04),
    measured("el", Parakeet, 20.70),
    measured("en", Parakeet, 4.85),
    measured("es", Parakeet, 3.45),
    measured("et", Parakeet, 17.73),
    measured("fi", Parakeet, 13.21),
    measured("fr", Parakeet, 5.15),
    measured("hr", Parakeet, 12.46),
    measured("hu", Parakeet, 15.72),
    measured("it", Parakeet, 3.00),
    measured("lt", Parakeet, 20.35),
    measured("lv", Parakeet, 22.84),
    measured("mt", Parakeet, 20.46),
    measured("nl", Parakeet, 7.48),
    measured("pl", Parakeet, 7.31),
    measured("pt", Parakeet, 4.76),
    measured("ro", Parakeet, 12.44),
    measured("ru", Parakeet, 5.51),
    measured("sk", Parakeet, 8.82),
    measured("sl", Parakeet, 24.03),
    measured("sv", Parakeet, 15.08),
    measured("uk", Parakeet, 6.79),
    measured("ja", FunAsr, 11.96),
    measured("ko", FunAsr, 8.28),
    measured("yue", FunAsr, 7.09),
    measured("zh", FunAsr, 10.78),
    measured("en", Whisper, 14.85),
    measured("ja", Whisper, 19.51),
    measured("ko", Whisper, 10.48),
    measured("yue", Whisper, 38.97),
    measured("zh", Whisper, 19.60),
    measured("hi", IndicConformer, 12.02),
    measured("hi", Whisper, 31.47),
];

/// The family to recommend for `preferred` languages, most preferred first,
/// out of every family Myna knows.
pub fn recommend<S: AsRef<str>>(preferred: &[S]) -> ModelFamily {
    recommend_among(preferred, &ModelFamily::ALL).unwrap_or(Whisper)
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
    let measured = language.as_deref().and_then(|language| {
        TABLE
            .iter()
            .filter(|entry| entry.language == language && candidates.contains(&entry.family))
            .min_by(|a, b| a.error_rate.total_cmp(&b.error_rate))
            .map(|entry| entry.family)
    });
    // Unmeasured, Whisper covers the most; past it, any candidate whose card
    // lists the language beats recommending nothing.
    measured
        .or_else(|| candidates.contains(&Whisper).then_some(Whisper))
        .or_else(|| {
            let language = language?;
            candidates
                .iter()
                .copied()
                .find(|family| family.languages().contains(&language.as_str()))
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ModelFamily::Nemotron;

    #[test]
    fn dictated_chinese_is_of_mixed_script_and_unset_is_english() {
        assert_eq!(dictated(Some("zh")).to_string(), "zh-mixed");
        assert_eq!(dictated(Some("zh-Hant")).to_string(), "zh-Hant");
        assert_eq!(dictated_in(None, &["C"]).to_string(), "en");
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
        for (locale, language, tongue) in [
            ("fr_FR.UTF-8", "fr", "fr"),
            ("fa_IR.UTF-8", "fa", "fa"),
            ("zh_CN.UTF-8", "zh", "zh-mixed"),
            ("en_GB.UTF-8", "en", "en"),
        ] {
            let names = names(locale);
            assert_eq!(resolve_spoken(None, &names), language, "{locale}");
            assert_eq!(resolve_spoken(Some(""), &names), language, "{locale}");
            assert_eq!(dictated_in(None, &names).to_string(), tongue, "{locale}");
        }
    }

    #[test]
    fn a_stored_spoken_language_beats_the_desktops() {
        let names = names("fr_FR.UTF-8");
        assert_eq!(resolve_spoken(Some("de"), &names), "de");
        assert_eq!(dictated_in(Some("zh"), &names).to_string(), "zh-mixed");
        assert_eq!(dictated_in(Some("en"), &names).to_string(), "en");
    }

    #[test]
    fn language_lists_take_the_first_language_and_the_c_locale_is_english() {
        // `LANGUAGE=fa:fr` reaches glib as the expanded list, fa first.
        assert_eq!(resolve_spoken(None, &["fa", "fa.UTF-8", "fr", "C"]), "fa");
        assert_eq!(resolve_spoken(None, &["zh_CN", "zh", "C"]), "zh");
        for c in [["C"], ["POSIX"], ["C.UTF-8"]] {
            assert_eq!(resolve_spoken(None, &c), "en");
        }
        assert_eq!(resolve_spoken(None, &[] as &[&str]), "en");
        assert_eq!(resolve_spoken(None, &["nb_NO.UTF-8"]), "no");
    }

    #[test]
    fn whisper_funasr_and_nemotron_take_the_spoken_language() {
        let takers: Vec<ModelFamily> = ModelFamily::ALL
            .into_iter()
            .filter(|family| family.takes_spoken_language())
            .collect();
        assert_eq!(takers, [Whisper, FunAsr, Nemotron]);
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
            assert_eq!(recommend(&[locale]), Parakeet, "{locale}");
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
            assert_eq!(recommend(&[locale]), FunAsr, "{locale}");
        }
    }

    #[test]
    fn a_language_no_card_measures_falls_back_to_whisper() {
        for locale in ["sr_RS", "cy_GB", "ar_EG.UTF-8", "tr_TR", "xx"] {
            assert_eq!(recommend(&[locale]), Whisper, "{locale}");
        }
    }

    #[test]
    fn hindi_goes_to_indicconformer_and_to_whisper_without_it() {
        assert_eq!(recommend(&["hi_IN"]), IndicConformer);
        assert_eq!(recommend(&["hi_IN.UTF-8", "en_IN"]), IndicConformer);
        assert_eq!(
            recommend_among(&["hi_IN"], &[Parakeet, Whisper]),
            Some(Whisper)
        );
        assert_eq!(recommend_among(&["en_IN"], &[IndicConformer]), None);
    }

    #[test]
    fn nothing_to_go_on_falls_back_to_whisper() {
        assert_eq!(recommend::<&str>(&[]), Whisper);
        assert_eq!(recommend(&["C", "POSIX", ""]), Whisper);
    }

    #[test]
    fn only_the_most_preferred_language_decides() {
        assert_eq!(recommend(&["cy_GB", "en_GB", "en"]), Whisper);
        assert_eq!(recommend(&["ja_JP", "en"]), FunAsr);
        assert_eq!(recommend(&["en_GB", "ja"]), Parakeet);
    }

    #[test]
    fn locale_names_that_are_not_languages_are_skipped() {
        assert_eq!(recommend(&["C", "ja_JP"]), FunAsr);
        assert_eq!(recommend(&["POSIX", "C.UTF-8", "de"]), Parakeet);
    }

    #[test]
    fn the_lowest_error_rate_breaks_a_tie_between_candidates() {
        assert_eq!(recommend_among(&["ko"], &[FunAsr, Whisper]), Some(FunAsr));
        assert_eq!(
            recommend_among(&["en_US"], &ModelFamily::ALL),
            Some(Parakeet)
        );
        assert_eq!(recommend_among(&["ko"], &[Whisper, FunAsr]), Some(FunAsr));
    }

    #[test]
    fn without_the_best_family_the_next_measured_one_wins() {
        assert_eq!(recommend_among(&["zh_TW"], &[Whisper]), Some(Whisper));
        assert_eq!(recommend_among(&["de"], &[FunAsr, Whisper]), Some(Whisper));
    }

    #[test]
    fn among_the_installed_the_best_measured_one_is_recommended() {
        for locale in ["zh_CN", "ja_JP", "ko_KR", "yue"] {
            assert_eq!(
                recommend_among(&[locale], &[Parakeet, Whisper]),
                Some(Whisper),
                "{locale}"
            );
            assert_eq!(
                recommend_among(&[locale], &[Parakeet, Whisper, FunAsr]),
                Some(FunAsr),
                "{locale}"
            );
        }
        assert_eq!(recommend_among(&["de_DE"], &[Whisper]), Some(Whisper));
    }

    #[test]
    fn funasr_is_never_recommended_for_english() {
        assert_eq!(recommend_among(&["en"], &[Whisper, FunAsr]), Some(Whisper));
        assert_eq!(recommend_among(&["en"], &[FunAsr, Whisper]), Some(Whisper));
        assert_eq!(recommend_among(&["en"], &[FunAsr]), None);
        assert!(!FunAsr.languages().contains(&"en"));
    }

    #[test]
    fn no_candidate_for_the_language_recommends_nothing() {
        assert_eq!(recommend_among(&["de"], &[FunAsr]), None);
        assert_eq!(recommend_among(&["ja"], &[Parakeet]), None);
        assert_eq!(recommend_among(&["en"], &[]), None);
        assert_eq!(recommend_among::<&str>(&[], &[Parakeet]), None);
        assert_eq!(
            recommend_among::<&str>(&[], &[Parakeet, Whisper]),
            Some(Whisper)
        );
    }

    #[test]
    fn every_measured_language_is_a_bare_lowercase_code() {
        for entry in TABLE {
            assert_eq!(
                language_code(entry.language).as_deref(),
                Some(entry.language)
            );
            assert!(entry.error_rate > 0.0 && entry.error_rate < 100.0);
        }
    }

    #[test]
    fn each_family_covers_what_its_card_lists() {
        assert_eq!(Parakeet.languages().len(), 25);
        assert_eq!(FunAsr.languages(), ["zh", "yue", "ja", "ko"]);
        assert_eq!(Whisper.languages().len(), 99);
        assert_eq!(IndicConformer.languages(), ["hi"]);
        for family in [Parakeet, FunAsr, IndicConformer] {
            let mut measured: Vec<&str> = TABLE
                .iter()
                .filter(|entry| entry.family == family)
                .map(|entry| entry.language)
                .collect();
            let mut covered = family.languages().to_vec();
            measured.sort_unstable();
            covered.sort_unstable();
            assert_eq!(covered, measured, "{family:?}");
        }
    }

    #[test]
    fn every_covered_language_has_one_endonym() {
        for family in ModelFamily::ALL {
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
            assert!(!name.is_empty());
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
            assert!(Whisper.languages().contains(&language), "{language}");
        }
        assert_eq!(user_language(&["nn_NO"]).as_deref(), Some("nn"));
    }

    #[test]
    fn families_are_named_by_their_snap() {
        for family in ModelFamily::ALL {
            assert_eq!(
                ModelFamily::from_snap_name(family.snap_name()),
                Some(family)
            );
        }
        assert_eq!(ModelFamily::from_snap_name("myna-fake-backend"), None);
        assert_eq!(Parakeet.snap_name(), "myna-parakeet");
        assert_eq!(FunAsr.snap_name(), "myna-funasr");
        assert_eq!(Whisper.snap_name(), "myna-whisper");
        assert_eq!(IndicConformer.snap_name(), "myna-indicconformer");
        assert_eq!(Nemotron.snap_name(), "myna-nemotron");
    }

    #[test]
    fn nemotron_is_a_known_streaming_family_of_35_languages() {
        assert_eq!(ModelFamily::from_snap_name("myna-nemotron"), Some(Nemotron));
        assert!(ModelFamily::ALL.contains(&Nemotron));
        assert_eq!(Nemotron.languages().len(), 35);
        let streamers: Vec<ModelFamily> = ModelFamily::ALL
            .into_iter()
            .filter(|family| family.streams_by_default())
            .collect();
        assert_eq!(streamers, [Parakeet, FunAsr, IndicConformer, Nemotron]);
    }

    #[test]
    fn nemotron_is_never_recommended_over_a_measured_family() {
        for language in Nemotron.languages() {
            assert_ne!(recommend(&[*language]), Nemotron, "{language}");
        }
        for language in [
            "en_US", "de", "ja_JP", "hi_IN", "zh_CN", "cy_GB", "fr", "ko_KR",
        ] {
            assert_eq!(
                recommend_among(&[language], &[Parakeet, Whisper, FunAsr, IndicConformer]),
                recommend_among(&[language], &ModelFamily::ALL),
                "{language}"
            );
        }
    }

    #[test]
    fn dictation_recommendations_are_the_same_with_nemotron_known() {
        for (language, family) in [
            ("en_US", Parakeet),
            ("de", Parakeet),
            ("pt_BR", Parakeet),
            ("ja_JP", FunAsr),
            ("zh_CN", FunAsr),
            ("ko_KR", FunAsr),
            ("hi_IN", IndicConformer),
            ("ar", Whisper),
            ("he", Whisper),
            ("tr", Whisper),
            ("cy_GB", Whisper),
        ] {
            assert_eq!(recommend(&[language]), family, "{language}");
        }
    }

    #[test]
    fn an_unmeasured_family_that_covers_the_language_beats_nothing() {
        assert_eq!(recommend_among(&["ja"], &[Nemotron]), Some(Nemotron));
        assert_eq!(
            recommend_among(&["ja"], &[Nemotron, Whisper]),
            Some(Whisper)
        );
        assert_eq!(recommend_among(&["ja"], &[Nemotron, FunAsr]), Some(FunAsr));
        assert_eq!(recommend_among(&["cy"], &[Nemotron]), None);
    }
}
