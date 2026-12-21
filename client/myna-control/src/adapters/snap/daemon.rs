//! The daemon of every release before it published `Packaging`: always the
//! snap, whose files go through the portal as `snap.myna`.

use myna_core::packaging::{Kind, Packaging};

use crate::adapters::snap::install::MYNA_SNAP;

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
    fn the_released_daemon_is_the_myna_snap() {
        let got = released();
        assert_eq!(got.portal_app_id.as_deref(), Some("snap.myna"));
        assert_eq!(got.hud, ["snap", "run", "myna.hud"]);
        assert_eq!(got.captions, ["snap", "run", "myna.captions"]);
    }
}
