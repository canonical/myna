//! A tree build, which has no installed catalogs, shows the shipped
//! translations when `MYNA_CONFIG_LOCALEDIR` names what
//! `dev/dev-locales.sh` compiled: French and Chinese read translated, Farsi
//! (no catalog yet) stays English.

use std::process::Command;

#[test]
fn compiled_catalogs_translate_the_window_in_french_and_chinese_and_not_farsi() {
    let dir = std::env::temp_dir().join(format!("myna-dev-locales-{}", std::process::id()));
    let status = Command::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../dev/dev-locales.sh"
    ))
    .arg(&dir)
    .status()
    .expect("run dev-locales.sh (needs msgfmt from gettext)");
    assert!(status.success());

    assert!(
        gettextrs::setlocale(gettextrs::LocaleCategory::LcAll, "en_US.UTF-8").is_some(),
        "en_US.UTF-8 is not installed (`locale -a` lacks it): gettext reads no catalog \
         without it; run `locale-gen en_US.UTF-8`"
    );
    // Any locale but C lets LANGUAGE pick the catalog.
    #[expect(unsafe_code, reason = "isolated integration test environment")]
    // SAFETY: this binary has one test, with no other environment readers;
    // no library worker threads have been started yet.
    unsafe {
        std::env::set_var("LC_ALL", "en_US.UTF-8");
    };
    #[expect(unsafe_code, reason = "isolated integration test environment")]
    // SAFETY: this binary has one test, with no other environment readers;
    // no library worker threads have been started yet.
    unsafe {
        std::env::set_var("MYNA_CONFIG_LOCALEDIR", &dir);
    };
    for (language, tab) in [("fr", "Dictée"), ("zh_CN", "听写"), ("fa", "Dictation")] {
        #[expect(unsafe_code, reason = "isolated integration test environment")]
        // SAFETY: this binary has one test, with no other environment readers;
        // no library worker threads have been started yet.
        unsafe {
            std::env::set_var("LANGUAGE", language);
        };
        myna_config::init_i18n();
        assert_eq!(gettextrs::gettext("Dictation"), tab, "{language}");
    }
}
