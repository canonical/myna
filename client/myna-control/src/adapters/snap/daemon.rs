//! The daemon of every release before it published `Packaging`: always the
//! snap, whose files go through the portal as `snap.myna`.

use myna_core::packaging::{Kind, Packaging};

use crate::adapters::snap::install::MYNA_SNAP;

/// Whether this machine has snapd: its socket or its binaries exist. Looks,
/// never connects.
pub fn snapd_present() -> bool {
    snapd_present_in(std::path::Path::new("/"))
}

fn snapd_present_in(root: &std::path::Path) -> bool {
    ["run/snapd.socket", "usr/lib/snapd/snapd", "usr/bin/snap"]
        .iter()
        .any(|path| root.join(path).exists())
}

/// What an older daemon, which cannot say, is.
pub fn released() -> Packaging {
    let app = |app: &str| {
        ["snap", "run", &format!("{MYNA_SNAP}.{app}")]
            .map(str::to_owned)
            .to_vec()
    };
    Packaging {
        kind: Kind::Snap,
        portal_app_id: Some(format!("snap.{MYNA_SNAP}")),
        hud: app("hud"),
        captions: app("captions"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapd_is_present_when_its_socket_or_binary_is() {
        let root = std::env::temp_dir().join(format!("myna-snapd-{}", std::process::id()));
        drop(std::fs::remove_dir_all(&root));
        assert!(!snapd_present_in(&root));
        for path in ["run/snapd.socket", "usr/lib/snapd/snapd", "usr/bin/snap"] {
            let file = root.join(path);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(&file, "").unwrap();
            assert!(snapd_present_in(&root), "{path}");
            std::fs::remove_file(&file).unwrap();
        }
        assert!(!snapd_present_in(&root));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn the_released_daemon_is_the_myna_snap() {
        let got = released();
        assert_eq!(got.portal_app_id.as_deref(), Some("snap.myna"));
        assert_eq!(got.hud, ["snap", "run", "myna.hud"]);
        assert_eq!(got.captions, ["snap", "run", "myna.captions"]);
    }
}
