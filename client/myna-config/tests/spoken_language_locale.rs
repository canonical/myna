//! The "You speak" row and dropdown when no spoken language is stored: the
//! desktop's language, named, in the interface language, for French,
//! Persian (right to left) and Chinese. The frames are given as a catalog
//! would translate them, so no installed locale is needed.

use myna_config::graphs_view::{assumed_with, spoken_languages, system_entry_with};

/// Locale names as `g_get_language_names()` lists them for `locale`.
fn locale_names(locale: &str) -> Vec<String> {
    let region = locale.split('.').next().unwrap();
    let bare = region.split('_').next().unwrap();
    [locale, region, bare, "C"].map(str::to_owned).to_vec()
}

const ROW: &str = "{language}, from your system language";
const ENTRY: &str = "{language} (system)";

#[test]
fn the_row_and_dropdown_name_the_desktops_language_in_the_interface_language() {
    let english = |locale: &str| {
        let names = locale_names(locale);
        (
            assumed_with("", &names, ROW),
            system_entry_with(&names, ENTRY),
        )
    };
    // Untranslated, the frame is English but the name is already resolved.
    let ((tag, row), entry) = english("fr_FR.UTF-8");
    assert_eq!(
        (tag.as_str(), row.as_str(), entry.as_str()),
        (
            "fr",
            "Français, from your system language",
            "Français (system)"
        )
    );
    let ((tag, row), _) = english("zh_CN.UTF-8");
    assert_eq!(
        (tag.as_str(), row.as_str()),
        ("zh", "中文, from your system language")
    );

    let names = locale_names("fr_FR.UTF-8");
    assert_eq!(
        assumed_with("", &names, "{language}, d'après la langue du système").1,
        "Français, d'après la langue du système"
    );
    assert_eq!(
        system_entry_with(&names, "{language} (système)"),
        "Français (système)"
    );
    // A stored language keeps its own frame, whatever the desktop says.
    assert_eq!(assumed_with("de", &names, ROW).0, "de");

    let names = locale_names("fa_IR.UTF-8");
    let (tag, row) = assumed_with("", &names, "{language}، از زبان سیستم");
    assert_eq!((tag.as_str(), row.as_str()), ("fa", "فارسی، از زبان سیستم"));
    assert_eq!(
        system_entry_with(&names, "{language} (سیستم)"),
        "فارسی (سیستم)"
    );
    let rtl = |c: char| ('\u{0590}'..='\u{08FF}').contains(&c);
    assert!(row.chars().next().is_some_and(rtl), "{row}");

    let names = locale_names("zh_CN.UTF-8");
    let (tag, row) = assumed_with("", &names, "{language}，来自系统语言");
    assert_eq!((tag.as_str(), row.as_str()), ("zh", "中文，来自系统语言"));
    assert_eq!(
        system_entry_with(&names, "{language}（系统）"),
        "中文（系统）"
    );
    // The dropdown lists Chinese, so the resolved language can be picked.
    assert!(spoken_languages().contains(&"zh".to_owned()));
}
