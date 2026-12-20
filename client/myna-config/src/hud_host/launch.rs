//! How to start what the host supervises, the HUD and the captions window:
//! its override variable's binary if set (a build tree's, which a packaged
//! snap must not shadow), else the snap's app, hosting itself as the
//! session's display protocol needs.

use myna_platform::SessionKind;

pub const OVERRIDE_ENV: &str = "MYNA_HUD_BINARY";

/// What the host runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Child {
    /// The dictation pill, `myna.hud`.
    Hud,
    /// The live-captions window, `myna.captions`.
    Captions,
}

impl Child {
    /// The variable naming a binary to run instead of the snap's.
    pub fn override_env(self) -> &'static str {
        match self {
            Self::Hud => OVERRIDE_ENV,
            Self::Captions => "MYNA_CAPTIONS_BINARY",
        }
    }

    fn snap_app(self) -> &'static str {
        match self {
            Self::Hud => "myna.hud",
            Self::Captions => "myna.captions",
        }
    }

    /// What the logs call it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Hud => "the HUD",
            Self::Captions => "the captions window",
        }
    }
}

/// `myna-hud --host` for a session: a layer surface on Wayland, else an X11
/// window, which is also what a session naming no display gets.
pub fn host(kind: SessionKind) -> &'static str {
    match kind {
        SessionKind::Wayland => "layer-shell",
        SessionKind::X11 | SessionKind::Unknown => "x11",
    }
}

/// What to run to host `child` in a `kind` session, or why nothing can.
pub fn argv(
    child: Child,
    kind: SessionKind,
    getenv: impl Fn(&str) -> Option<String>,
    is_executable: impl Fn(&str) -> bool,
) -> Result<Vec<String>, String> {
    let host = ["--host", host(kind)].map(str::to_owned);
    let name = child.override_env();
    let mut argv = match getenv(name).filter(|path| !path.is_empty()) {
        // A bad override is a configuration error, never a silent fallback.
        Some(path) if is_executable(&path) => vec![path],
        Some(path) => return Err(format!("{name} is not executable: {path}")),
        None if is_executable("snap") || is_executable("/usr/bin/snap") => {
            ["snap", "run", child.snap_app()]
                .map(str::to_owned)
                .to_vec()
        }
        None => return Err("snap is not installed".to_owned()),
    };
    argv.extend(host);
    Ok(argv)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(pairs: &'static [(&str, &str)]) -> impl Fn(&str) -> Option<String> + use<> {
        move |name| {
            pairs
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| (*value).to_owned())
        }
    }

    #[test]
    fn the_packaged_hud_is_the_snap_app() {
        let got = argv(Child::Hud, SessionKind::X11, env(&[]), |path| {
            path == "/usr/bin/snap"
        })
        .unwrap();
        assert_eq!(got, ["snap", "run", "myna.hud", "--host", "x11"]);
    }

    #[test]
    fn the_override_wins_over_the_snap() {
        let got = argv(
            Child::Hud,
            SessionKind::X11,
            env(&[(OVERRIDE_ENV, "/t/myna-hud")]),
            |_| true,
        )
        .unwrap();
        assert_eq!(got, ["/t/myna-hud", "--host", "x11"]);
    }

    #[test]
    fn a_missing_override_is_an_error_not_a_fallback() {
        let error = argv(
            Child::Hud,
            SessionKind::X11,
            env(&[(OVERRIDE_ENV, "/t/none")]),
            |path| path != "/t/none",
        )
        .unwrap_err();
        assert!(error.contains("/t/none"));
    }

    #[test]
    fn an_empty_override_is_unset() {
        let got = argv(
            Child::Hud,
            SessionKind::X11,
            env(&[(OVERRIDE_ENV, "")]),
            |path| path == "snap",
        )
        .unwrap();
        assert_eq!(got[0], "snap");
    }

    #[test]
    fn a_wayland_session_gets_a_layer_surface() {
        let got = argv(Child::Hud, SessionKind::Wayland, env(&[]), |_| true).unwrap();
        assert_eq!(got[got.len() - 2..], ["--host", "layer-shell"]);
        assert_eq!(host(SessionKind::Unknown), "x11");
    }

    #[test]
    fn the_captions_window_is_the_snaps_with_its_own_override() {
        let got = argv(Child::Captions, SessionKind::Wayland, env(&[]), |path| {
            path == "snap"
        })
        .unwrap();
        assert_eq!(
            got,
            ["snap", "run", "myna.captions", "--host", "layer-shell"]
        );
        let got = argv(
            Child::Captions,
            SessionKind::X11,
            env(&[
                (OVERRIDE_ENV, "/t/myna-hud"),
                ("MYNA_CAPTIONS_BINARY", "/t/c"),
            ]),
            |_| true,
        )
        .unwrap();
        assert_eq!(got, ["/t/c", "--host", "x11"]);
    }

    #[test]
    fn no_snap_and_no_override_is_an_error() {
        assert!(argv(Child::Hud, SessionKind::X11, env(&[]), |_| false).is_err());
    }
}
