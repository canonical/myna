//! A daemon running as a snap: confined, so its files come through the
//! document portal as `snap.<instance>`, and its HUD and captions are the
//! snap's own apps, run through `snap run`.

use std::path::{Path, PathBuf};

use myna_core::packaging::{Kind, Packaging};
use myna_core::provider_trust::ProviderTrust;

/// A snap trusts the providers Myna curates: any snap can declare a
/// provider role on the shared plug.
pub const TRUST: ProviderTrust =
    ProviderTrust::curated(&myna_graphs::text::CURATED, &myna_core::voice_wire::CURATED);

/// Where the document portal is mounted for a snap, whose `$XDG_RUNTIME_DIR`
/// is a folder in the user's.
pub fn portal_mount(runtime_dir: &Path) -> Option<PathBuf> {
    Some(runtime_dir.parent()?.join("doc"))
}

/// The packaging of the snap instance named in the environment, if any.
pub fn identify(getenv: impl Fn(&str) -> Option<String>) -> Option<Packaging> {
    let instance = getenv("SNAP_INSTANCE_NAME").filter(|name| !name.is_empty())?;
    let app = |app: &str| {
        ["snap", "run", &format!("{instance}.{app}")]
            .map(str::to_owned)
            .to_vec()
    };
    Some(Packaging {
        kind: Kind::Snap,
        portal_app_id: Some(format!("snap.{instance}")),
        hud: app("hud"),
        captions: app("captions"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_instance_names_the_portal_identity_and_the_apps() {
        let got =
            identify(|name| (name == "SNAP_INSTANCE_NAME").then(|| "myna".to_owned())).unwrap();
        assert_eq!(got.portal_app_id.as_deref(), Some("snap.myna"));
        assert_eq!(got.hud, ["snap", "run", "myna.hud"]);
        assert_eq!(got.captions, ["snap", "run", "myna.captions"]);
    }

    #[test]
    fn a_snap_wins_over_a_stray_flatpak_file() {
        let got = crate::adapters::detect(
            |name| (name == "SNAP_INSTANCE_NAME").then(|| "myna".to_owned()),
            || Some("[Application]\nname=org.x.Y\n".into()),
        );
        assert_eq!(got.kind, Kind::Snap);
    }

    #[test]
    fn the_portal_mount_is_beside_the_snaps_own_folder() {
        assert_eq!(
            portal_mount(Path::new("/run/user/7/snap.myna")).as_deref(),
            Some(Path::new("/run/user/7/doc"))
        );
    }

    #[test]
    fn an_unset_or_empty_instance_is_no_snap() {
        assert_eq!(identify(|_| None), None);
        assert_eq!(identify(|_| Some(String::new())), None);
    }
}
