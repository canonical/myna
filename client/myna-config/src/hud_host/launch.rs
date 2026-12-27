//! How to start what the host supervises, the HUD and the captions window,
//! beside the daemon that is running: its override variable's binary if set
//! (a build tree's, which a packaged daemon's own must not shadow), else
//! what the daemon's packaging says (`myna_core::packaging`), hosting itself
//! as the session's display protocol needs.

use myna_core::packaging::{Packaging, Program};
use std::path::PathBuf;

use myna_platform::SessionKind;

/// What the host runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Child {
    /// The dictation pill.
    Hud,
    /// The live-captions window.
    Captions,
}

impl Child {
    fn program(self) -> Program {
        match self {
            Self::Hud => Program::Hud,
            Self::Captions => Program::Captions,
        }
    }

    /// The variable that asks the child to quit when it has nothing to show.
    pub fn idle_exit_env(self) -> &'static str {
        match self {
            Self::Hud => "MYNA_HUD_IDLE_EXIT_S",
            Self::Captions => "MYNA_CAPTIONS_IDLE_EXIT_S",
        }
    }

    /// The variable naming a binary to run instead of the packaged one.
    pub fn override_env(self) -> &'static str {
        self.program().override_env()
    }

    /// The GSK renderer the child draws with unless the session names one.
    /// GTK's default Vulkan renderer probes /etc/vulkan, and lavapipe's
    /// worker threads crashed the pill, taking the X11 clipboard with it.
    /// The pill's ribbon is a GL area; the captions window is flat colour.
    pub fn renderer(self) -> &'static str {
        match self {
            Self::Hud => "ngl",
            Self::Captions => "cairo",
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

/// What to run to host `child` beside the daemon packaged as `packaging` in
/// a `kind` session, or why nothing can.
pub fn argv(
    child: Child,
    kind: SessionKind,
    packaging: &Packaging,
    getenv: impl Fn(&str) -> Option<String>,
    is_executable: impl Fn(&str) -> bool,
    exe_dir: Option<&str>,
) -> Result<Vec<String>, String> {
    let mut argv = packaging.launch(child.program(), getenv, is_executable, exe_dir)?;
    argv.extend(["--host", host(kind)].map(str::to_owned));
    Ok(argv)
}

/// Whether `path` is a file someone may run; a bare name is looked up on
/// the `PATH`.
pub fn is_executable(path: &str) -> bool {
    use std::os::unix::fs::PermissionsExt;
    let candidates: Vec<PathBuf> = if path.contains('/') {
        vec![path.into()]
    } else {
        std::env::var_os("PATH")
            .map(|paths| {
                std::env::split_paths(&paths)
                    .map(|dir| dir.join(path))
                    .collect()
            })
            .unwrap_or_default()
    };
    candidates.iter().any(|candidate| {
        std::fs::metadata(candidate)
            .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use myna_control::adapters::snap::daemon;

    const OVERRIDE_ENV: &str = "MYNA_HUD_BINARY";

    #[test]
    fn each_child_has_its_own_idle_exit_variable() {
        assert_eq!(Child::Hud.idle_exit_env(), myna_core::idle_exit::HUD_ENV);
        assert_eq!(
            Child::Captions.idle_exit_env(),
            myna_core::idle_exit::CAPTIONS_ENV
        );
    }

    fn env(pairs: &'static [(&str, &str)]) -> impl Fn(&str) -> Option<String> + use<> {
        move |name| {
            pairs
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| (*value).to_owned())
        }
    }

    fn run(
        packaging: &Packaging,
        pairs: &'static [(&str, &str)],
        executable: &'static [&str],
    ) -> Result<Vec<String>, String> {
        argv(
            Child::Hud,
            SessionKind::X11,
            packaging,
            env(pairs),
            |path| executable.contains(&path),
            None,
        )
    }

    #[test]
    fn a_snap_daemons_hud_is_the_snap_app_even_with_a_system_binary() {
        let got = run(&daemon::released(), &[], &["/usr/bin/snap", "myna-hud"]).unwrap();
        assert_eq!(got, ["snap", "run", "myna.hud", "--host", "x11"]);
    }

    #[test]
    fn a_native_daemons_hud_is_the_binary_never_snap() {
        let got = run(&Packaging::default(), &[], &["snap", "myna-hud"]).unwrap();
        assert_eq!(got, ["myna-hud", "--host", "x11"]);
        assert!(run(&Packaging::default(), &[], &["snap"]).is_err());
    }

    #[test]
    fn the_override_wins_over_the_packaging() {
        let got = run(
            &daemon::released(),
            &[(OVERRIDE_ENV, "/t/myna-hud")],
            &["/t/myna-hud", "snap"],
        )
        .unwrap();
        assert_eq!(got, ["/t/myna-hud", "--host", "x11"]);
    }

    #[test]
    fn a_missing_override_is_an_error_not_a_fallback() {
        let error = run(&daemon::released(), &[(OVERRIDE_ENV, "/t/none")], &["snap"]).unwrap_err();
        assert!(error.contains("/t/none"));
    }

    #[test]
    fn an_empty_override_is_unset() {
        let got = run(&daemon::released(), &[(OVERRIDE_ENV, "")], &["snap"]).unwrap();
        assert_eq!(got[0], "snap");
    }

    #[test]
    fn a_wayland_session_gets_a_layer_surface() {
        let got = argv(
            Child::Hud,
            SessionKind::Wayland,
            &Packaging::default(),
            env(&[]),
            |_| true,
            None,
        )
        .unwrap();
        assert_eq!(got[got.len() - 2..], ["--host", "layer-shell"]);
        assert_eq!(host(SessionKind::Unknown), "x11");
    }

    #[test]
    fn no_snap_for_a_snap_daemon_is_an_error() {
        assert!(run(&daemon::released(), &[], &[]).is_err());
    }

    #[test]
    fn the_captions_window_is_the_daemons_with_its_own_override() {
        let got = argv(
            Child::Captions,
            SessionKind::Wayland,
            &daemon::released(),
            env(&[]),
            |path| path == "snap",
            None,
        )
        .unwrap();
        assert_eq!(
            got,
            ["snap", "run", "myna.captions", "--host", "layer-shell"]
        );
        let got = argv(
            Child::Captions,
            SessionKind::X11,
            &daemon::released(),
            env(&[
                (OVERRIDE_ENV, "/t/myna-hud"),
                ("MYNA_CAPTIONS_BINARY", "/t/c"),
            ]),
            |_| true,
            None,
        )
        .unwrap();
        assert_eq!(got, ["/t/c", "--host", "x11"]);
    }
}
