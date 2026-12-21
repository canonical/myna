//! What the daemon learns about the packaging it runs in. Each packaging has
//! its own module; the rest of the daemon sees only [`current`].

pub mod flatpak;
pub mod snap;

use std::sync::OnceLock;

use myna_core::packaging::{Kind, Packaging};
use myna_core::provider_trust::ProviderTrust;

/// The packaging in the daemon's own environment: a sandbox's identity when
/// one says so, else an unconfined (native) daemon.
pub fn detect(
    getenv: impl Fn(&str) -> Option<String>,
    flatpak_info: impl FnOnce() -> Option<String>,
) -> Packaging {
    snap::identify(getenv)
        .or_else(|| flatpak_info().and_then(|info| flatpak::identify(&info)))
        .unwrap_or_default()
}

/// The providers this packaging takes text models and voices from.
pub fn trust(packaging: &Packaging) -> ProviderTrust {
    match packaging.kind {
        Kind::Snap => snap::TRUST,
        Kind::Flatpak | Kind::Native => ProviderTrust::DIRECTORY,
    }
}

/// Where the document portal is mounted for a daemon packaged as
/// `packaging` that keeps the mount it started with; `None` for one that
/// sees a new mount itself.
pub fn portal_mount(packaging: &Packaging) -> Option<std::path::PathBuf> {
    match packaging.kind {
        Kind::Snap => {
            snap::portal_mount(std::path::Path::new(&std::env::var_os("XDG_RUNTIME_DIR")?))
        }
        Kind::Flatpak | Kind::Native => None,
    }
}

/// [`detect`] for this process, read once.
pub fn current() -> &'static Packaging {
    static CURRENT: OnceLock<Packaging> = OnceLock::new();
    CURRENT.get_or_init(|| {
        detect(
            |name| std::env::var(name).ok(),
            || std::fs::read_to_string(flatpak::INFO).ok(),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use myna_core::packaging::Kind;

    fn env(pairs: &'static [(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        move |name| {
            pairs
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| (*value).to_owned())
        }
    }

    #[test]
    fn no_sandbox_says_native_and_unconfined() {
        let got = detect(env(&[]), || None);
        assert_eq!(got.kind, Kind::Native);
        assert!(!got.confined());
    }

    #[test]
    fn a_snap_wins_over_a_stray_flatpak_file() {
        let got = detect(env(&[("SNAP_INSTANCE_NAME", "myna")]), || {
            Some("[Application]\nname=org.x.Y\n".into())
        });
        assert_eq!(got.kind, Kind::Snap);
    }

    #[test]
    fn a_flatpak_info_makes_a_flatpak() {
        let got = detect(env(&[]), || Some("[Application]\nname=org.x.Y\n".into()));
        assert_eq!(got.kind, Kind::Flatpak);
        assert_eq!(got.portal_app_id.as_deref(), Some("org.x.Y"));
    }
}
