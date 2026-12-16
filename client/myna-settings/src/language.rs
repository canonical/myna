//! Session-locale wrappers around `myna_core::language` and `myna_graphs::text`.

use myna_core::language::resolve_spoken;
use myna_graphs::text::dictated_in;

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

/// `dictated_in` against the running session's locale: unset reads as the
/// desktop's language.
pub fn dictated(language: Option<&str>) -> myna_graphs::text::Tongue {
    dictated_in(language, &system_language_names())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dictated_respects_explicit_language_and_chinese_mixed_script() {
        assert_eq!(dictated(Some("de")).to_string(), "de");
        assert_eq!(dictated(Some("zh")).to_string(), "zh-mixed");
    }
}
