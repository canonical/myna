//! The "You speak" row and dropdown when no spoken language is stored: the
//! desktop's language, named, in the interface language, for French,
//! Persian (right to left) and Chinese.

use std::path::PathBuf;
use std::process::Command;

use myna_config::graphs_view::{assumed_in, spoken_languages, system_entry};

/// Locale names as `g_get_language_names()` lists them for `locale`.
fn locale_names(locale: &str) -> Vec<String> {
    let region = locale.split('.').next().unwrap();
    let bare = region.split('_').next().unwrap();
    [locale, region, bare, "C"].map(str::to_owned).to_vec()
}

/// Compile a catalog translating the two strings the row adds into `lang`
/// and make gettext read it: any locale but `C` lets `LANGUAGE` pick the
/// catalog, so the session's own is stood in by en_US.
fn translate(lang: &str, row: &str, entry: &str) {
    let dir: PathBuf = std::env::temp_dir().join(format!("myna-lang-{}", std::process::id()));
    let messages = dir.join(lang).join("LC_MESSAGES");
    std::fs::create_dir_all(&messages).unwrap();
    let po = dir.join(format!("{lang}.po"));
    std::fs::write(
        &po,
        format!(
            "msgid \"\"\nmsgstr \"Content-Type: text/plain; charset=UTF-8\\n\"\n\n\
             msgid \"{{language}}, from your system language\"\nmsgstr \"{row}\"\n\n\
             msgid \"System language ({{language}})\"\nmsgstr \"{entry}\"\n"
        ),
    )
    .unwrap();
    let status = Command::new("msgfmt")
        .arg("-o")
        .arg(messages.join("myna-config.mo"))
        .arg(&po)
        .status()
        .expect("msgfmt");
    assert!(status.success());
    std::env::set_var("LANGUAGE", lang);
    assert!(
        gettextrs::setlocale(gettextrs::LocaleCategory::LcMessages, "en_US.UTF-8").is_some(),
        "needs the en_US.UTF-8 locale"
    );
    gettextrs::bindtextdomain("myna-config", &dir).unwrap();
    gettextrs::bind_textdomain_codeset("myna-config", "UTF-8").unwrap();
    gettextrs::textdomain("myna-config").unwrap();
}

#[test]
fn the_row_and_dropdown_name_the_desktops_language_in_the_interface_language() {
    let english = |locale: &str| {
        let names = locale_names(locale);
        (assumed_in("", &names), system_entry(&names))
    };
    // Untranslated, the frame is English but the name is already resolved.
    let ((tag, row), entry) = english("fr_FR.UTF-8");
    assert_eq!(
        (tag.as_str(), row.as_str(), entry.as_str()),
        (
            "fr",
            "Français, from your system language",
            "System language (Français)"
        )
    );
    let ((tag, row), _) = english("zh_CN.UTF-8");
    assert_eq!(
        (tag.as_str(), row.as_str()),
        ("zh", "中文, from your system language")
    );

    translate(
        "fr",
        "{language}, d'après la langue du système",
        "Langue du système ({language})",
    );
    let names = locale_names("fr_FR.UTF-8");
    assert_eq!(
        assumed_in("", &names).1,
        "Français, d'après la langue du système"
    );
    assert_eq!(system_entry(&names), "Langue du système (Français)");
    // A stored language keeps its own frame, whatever the desktop says.
    assert_eq!(assumed_in("de", &names).0, "de");

    translate("fa", "{language}، از زبان سیستم", "زبان سیستم ({language})");
    let names = locale_names("fa_IR.UTF-8");
    let (tag, row) = assumed_in("", &names);
    assert_eq!((tag.as_str(), row.as_str()), ("fa", "فارسی، از زبان سیستم"));
    assert_eq!(system_entry(&names), "زبان سیستم (فارسی)");
    let rtl = |c: char| ('\u{0590}'..='\u{08FF}').contains(&c);
    assert!(row.chars().next().is_some_and(rtl), "{row}");

    translate(
        "zh_CN",
        "{language}，来自系统语言",
        "系统语言（{language}）",
    );
    let names = locale_names("zh_CN.UTF-8");
    let (tag, row) = assumed_in("", &names);
    assert_eq!((tag.as_str(), row.as_str()), ("zh", "中文，来自系统语言"));
    assert_eq!(system_entry(&names), "系统语言（中文）");
    // The dropdown lists Chinese, so the resolved language can be picked.
    assert!(spoken_languages().contains(&"zh".to_owned()));
}
