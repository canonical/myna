//! How the running daemon is packaged, and how the rest of Myna finds the
//! programs that go with it. The daemon publishes this as the `Packaging`
//! property of `com.canonical.Myna.Dictation`; Settings, the HUD host and the
//! Shell extension read it instead of guessing from what happens to be
//! installed. Detection lives with each packaging's adapter, never here.

use serde::{Deserialize, Serialize};

/// The `Packaging` property's name.
pub const PROPERTY: &str = "Packaging";

/// What a desktop shortcut runs to start or stop a dictation: the daemon's
/// `Toggle`, with no packaging's launcher in the way.
pub const TOGGLE_COMMAND: &str = "gdbus call --session --dest com.canonical.Myna.Dictation \
     --object-path /com/canonical/Myna/Dictation --method com.canonical.Myna.Dictation.Toggle";

/// The sandbox, if any, that the daemon runs in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Snap,
    Flatpak,
    /// Unconfined: a distribution package, a Nix profile or a tree build.
    #[default]
    Native,
}

/// One of the programs the daemon is served with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Program {
    Hud,
    Captions,
}

impl Program {
    /// The binary of a native install.
    pub const fn binary(self) -> &'static str {
        match self {
            Self::Hud => "myna-hud",
            Self::Captions => "myna-captions",
        }
    }

    /// The developer override: an absolute path to a tree build's binary.
    pub const fn override_env(self) -> &'static str {
        match self {
            Self::Hud => "MYNA_HUD_BINARY",
            Self::Captions => "MYNA_CAPTIONS_BINARY",
        }
    }
}

/// What the daemon says about how it is packaged.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Packaging {
    pub kind: Kind,
    /// The daemon's application id in the document portal; only a confined
    /// daemon has one, and only it needs a file granted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub portal_app_id: Option<String>,
    /// The command that runs the HUD inside the daemon's own packaging;
    /// empty for a native install, whose `myna-hud` is found on the path.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hud: Vec<String>,
    /// The same for the caption window.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub captions: Vec<String>,
}

impl Packaging {
    pub fn to_wire(&self) -> String {
        serde_json::to_string(self).unwrap_or_else(|_| r#"{"kind":"native"}"#.to_owned())
    }

    /// The daemon's answer, or `None` when it is not one.
    pub fn from_wire(wire: &str) -> Option<Self> {
        serde_json::from_str(wire).ok()
    }

    /// Whether the daemon may open only what the document portal gave it.
    pub fn confined(&self) -> bool {
        self.portal_app_id.is_some()
    }

    /// The command that starts `program` beside this daemon.
    ///
    /// 1. The developer override, which never falls back when it is wrong.
    /// 2. The daemon's own packaging: a snap's daemon gets its snap's app,
    ///    so a stray system binary never shadows it and a refresh never
    ///    waits on an unconfined copy.
    /// 3. A native daemon gets `exe_dir`'s sibling, then the path's.
    pub fn launch(
        &self,
        program: Program,
        getenv: impl Fn(&str) -> Option<String>,
        is_executable: impl Fn(&str) -> bool,
        exe_dir: Option<&str>,
    ) -> Result<Vec<String>, String> {
        let env = program.override_env();
        if let Some(path) = getenv(env).filter(|path| !path.is_empty()) {
            return if is_executable(&path) {
                Ok(vec![path])
            } else {
                Err(format!("{env} is not executable: {path}"))
            };
        }
        let hint = match program {
            Program::Hud => &self.hud,
            Program::Captions => &self.captions,
        };
        if let Some(launcher) = hint.first() {
            let found = is_executable(launcher) || is_executable(&format!("/usr/bin/{launcher}"));
            return if found {
                Ok(hint.clone())
            } else {
                Err(format!("{launcher} is not installed"))
            };
        }
        let binary = program.binary();
        exe_dir
            .map(|dir| format!("{dir}/{binary}"))
            .filter(|sibling| is_executable(sibling))
            .or_else(|| is_executable(binary).then(|| binary.to_owned()))
            .map(|found| vec![found])
            .ok_or_else(|| format!("{binary} is not installed"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap() -> Packaging {
        Packaging {
            kind: Kind::Snap,
            portal_app_id: Some("snap.myna".into()),
            hud: ["snap", "run", "myna.hud"].map(str::to_owned).to_vec(),
            captions: ["snap", "run", "myna.captions"].map(str::to_owned).to_vec(),
        }
    }

    fn no_env(_: &str) -> Option<String> {
        None
    }

    fn only(found: &'static [&str]) -> impl Fn(&str) -> bool {
        move |path| found.contains(&path)
    }

    #[test]
    fn the_wire_round_trips_and_omits_what_a_native_daemon_lacks() {
        let native = Packaging::default();
        assert_eq!(native.to_wire(), r#"{"kind":"native"}"#);
        for p in [native, snap()] {
            assert_eq!(Packaging::from_wire(&p.to_wire()), Some(p));
        }
        assert_eq!(Packaging::from_wire(""), None);
        assert_eq!(Packaging::from_wire(r#"{"kind":"nix"}"#), None);
    }

    #[test]
    fn only_a_daemon_with_a_portal_identity_is_confined() {
        assert!(snap().confined());
        assert!(!Packaging::default().confined());
    }

    #[test]
    fn a_snap_daemon_gets_its_snaps_app_even_beside_a_system_binary() {
        let got = snap().launch(Program::Hud, no_env, only(&["snap", "myna-hud"]), None);
        assert_eq!(got.unwrap(), ["snap", "run", "myna.hud"]);
        let got = snap().launch(Program::Captions, no_env, only(&["/usr/bin/snap"]), None);
        assert_eq!(got.unwrap(), ["snap", "run", "myna.captions"]);
    }

    #[test]
    fn a_snap_daemon_without_snap_is_an_error_not_a_system_binary() {
        let got = snap().launch(Program::Hud, no_env, only(&["myna-hud"]), None);
        assert!(got.unwrap_err().contains("snap is not installed"));
    }

    #[test]
    fn a_native_daemon_gets_the_sibling_then_the_path_never_snap() {
        let native = Packaging::default();
        let got = native.launch(
            Program::Hud,
            no_env,
            only(&["snap", "/t/myna-hud", "myna-hud"]),
            Some("/t"),
        );
        assert_eq!(got.unwrap(), ["/t/myna-hud"]);
        let got = native.launch(
            Program::Captions,
            no_env,
            only(&["snap", "myna-captions"]),
            Some("/t"),
        );
        assert_eq!(got.unwrap(), ["myna-captions"]);
        let got = native.launch(Program::Hud, no_env, only(&["snap"]), None);
        assert!(got.unwrap_err().contains("myna-hud is not installed"));
    }

    #[test]
    fn a_flatpak_daemons_hint_is_run_as_given() {
        let flatpak = Packaging {
            kind: Kind::Flatpak,
            portal_app_id: Some("com.canonical.Myna".into()),
            hud: ["flatpak", "run", "--command=myna-hud", "com.canonical.Myna"]
                .map(str::to_owned)
                .to_vec(),
            captions: Vec::new(),
        };
        let got = flatpak.launch(Program::Hud, no_env, only(&["flatpak"]), None);
        assert_eq!(got.unwrap()[2], "--command=myna-hud");
        assert!(
            flatpak
                .launch(Program::Captions, no_env, only(&["flatpak"]), None)
                .is_err()
        );
    }

    #[test]
    fn the_override_wins_and_a_bad_one_never_falls_back() {
        let set = |value: &'static str| {
            move |name: &str| (name == "MYNA_CAPTIONS_BINARY").then(|| value.to_owned())
        };
        let got = snap().launch(
            Program::Captions,
            set("/t/c"),
            only(&["/t/c", "snap"]),
            None,
        );
        assert_eq!(got.unwrap(), ["/t/c"]);
        let got = snap().launch(Program::Captions, set("/t/none"), only(&["snap"]), None);
        assert!(got.unwrap_err().contains("/t/none"));
        let got = snap().launch(Program::Captions, set(""), only(&["snap"]), None);
        assert_eq!(got.unwrap()[0], "snap");
        let hud_env = |name: &str| (name == "MYNA_CAPTIONS_BINARY").then(|| "/x".to_owned());
        let got = snap().launch(Program::Hud, hud_env, only(&["snap"]), None);
        assert_eq!(got.unwrap()[0], "snap");
    }
}
