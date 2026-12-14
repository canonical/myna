//! Whether Myna Settings and the myna snap it configures are the same
//! build. Both carry `dev/version.sh`'s version and ship in lock step, but
//! the snap refreshes on its own while the deb waits for apt.

use crate::diagnostics::InstalledSnap;

/// Which side is behind.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Skew {
    /// The deb is older than the snap.
    SettingsOlder { settings: String, myna: String },
    /// The snap is older than the deb.
    MynaOlder { settings: String, myna: String },
    /// Different builds neither of which is older, such as two branches.
    Differ { settings: String, myna: String },
}

/// `X.Y.Z` then the commit count of `X.Y.Z+gitN.<sha>`, or none for a
/// version this cannot read.
fn order(version: &str) -> Option<[u64; 4]> {
    let (release, build) = match version.split_once('+') {
        Some((release, build)) => (release, Some(build)),
        None => (version, None),
    };
    let mut parts = release.split('.').map(|p| p.parse::<u64>().ok());
    let (major, minor, patch) = (parts.next()??, parts.next()??, parts.next()??);
    if parts.next().is_some() {
        return None;
    }
    let commits = match build {
        None => 0,
        Some(build) => build.strip_prefix("git")?.split('.').next()?.parse().ok()?,
    };
    Some([major, minor, patch, commits])
}

/// How Settings at `settings` and the installed snaps differ; none when the
/// myna snap is the same build or is not installed.
pub fn skew(settings: &str, installed: &[InstalledSnap]) -> Option<Skew> {
    let myna = &installed.iter().find(|snap| snap.name == "myna")?.version;
    if myna == settings {
        return None;
    }
    let (settings, myna) = (settings.to_owned(), myna.clone());
    Some(match (order(&settings), order(&myna)) {
        (Some(s), Some(m)) if s < m => Skew::SettingsOlder { settings, myna },
        (Some(s), Some(m)) if s > m => Skew::MynaOlder { settings, myna },
        _ => Skew::Differ { settings, myna },
    })
}

impl Skew {
    /// The banner's one short line: libadwaita before 1.6 sizes a banner to
    /// its unbroken title, so the versions live in `text()`, behind its
    /// Details button.
    pub fn title(&self) -> String {
        match self {
            Skew::SettingsOlder { .. } => gettextrs::gettext("Myna Settings is out of date"),
            Skew::MynaOlder { .. } => gettextrs::gettext("Myna is out of date"),
            Skew::Differ { .. } => gettextrs::gettext("Myna and Myna Settings differ"),
        }
    }

    /// The warning, naming both versions and what brings them together.
    pub fn text(&self) -> String {
        let (frame, settings, myna) = match self {
            Skew::SettingsOlder { settings, myna } => (
                // TRANSLATORS: a warning; {settings} and {myna} are versions such as 0.4.0.
                gettextrs::gettext(
                    "Myna Settings {settings} is older than Myna {myna}: install the system updates",
                ),
                settings,
                myna,
            ),
            Skew::MynaOlder { settings, myna } => (
                // TRANSLATORS: a warning; {settings} and {myna} are versions such as 0.4.0.
                gettextrs::gettext(
                    "Myna {myna} is older than Myna Settings {settings}: Myna updates itself shortly",
                ),
                settings,
                myna,
            ),
            Skew::Differ { settings, myna } => (
                // TRANSLATORS: a warning; {settings} and {myna} are versions such as 0.4.0.
                gettextrs::gettext("Myna Settings {settings} does not match Myna {myna}"),
                settings,
                myna,
            ),
        };
        frame
            .replace("{settings}", settings)
            .replace("{myna}", myna)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn myna(version: &str) -> Vec<InstalledSnap> {
        vec![
            InstalledSnap {
                name: "myna-whisper".into(),
                version: "9.9.9".into(),
                ..InstalledSnap::default()
            },
            InstalledSnap {
                name: "myna".into(),
                version: version.into(),
                ..InstalledSnap::default()
            },
        ]
    }

    #[test]
    fn the_same_build_or_no_myna_says_nothing() {
        assert_eq!(skew("0.4.0", &myna("0.4.0")), None);
        assert_eq!(skew("0.4.0+git3.abc", &myna("0.4.0+git3.abc")), None);
        assert_eq!(skew("0.4.0", &[]), None);
    }

    #[test]
    fn the_side_behind_is_named() {
        assert!(matches!(
            skew("0.3.3", &myna("0.4.0")),
            Some(Skew::SettingsOlder { .. })
        ));
        assert!(matches!(
            skew("0.3.3+git273.5a9b210f", &myna("0.3.3+git271.7f70eaf9")),
            Some(Skew::MynaOlder { .. })
        ));
        assert!(matches!(
            skew("0.3.10", &myna("0.3.9+git40.aaa")),
            Some(Skew::MynaOlder { .. })
        ));
        assert!(matches!(
            skew("0.3.3", &myna("0.3.3+git1.abc")),
            Some(Skew::SettingsOlder { .. })
        ));
    }

    #[test]
    fn builds_neither_older_differ() {
        assert!(matches!(
            skew("0.3.3+git5.aaa", &myna("0.3.3+git5.bbb")),
            Some(Skew::Differ { .. })
        ));
        assert!(matches!(
            skew("0.3.3", &myna("unknown")),
            Some(Skew::Differ { .. })
        ));
    }

    #[test]
    fn the_title_is_short_and_names_no_version() {
        for (settings, myna_version) in [
            ("0.3.3", "0.4.0"),
            ("0.4.0", "0.3.3"),
            ("0.3.3+git5.a", "x"),
        ] {
            let skew = skew(settings, &myna(myna_version)).unwrap();
            assert!(skew.title().chars().count() < 32, "{}", skew.title());
            assert!(!skew.title().contains(|c: char| c.is_ascii_digit()));
        }
    }

    #[test]
    fn the_warning_names_both_versions() {
        let text = skew("0.3.3", &myna("0.4.0")).unwrap().text();
        assert!(text.contains("0.3.3") && text.contains("0.4.0"), "{text}");
    }
}
