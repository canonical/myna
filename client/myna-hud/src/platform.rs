//! The HUD's composition root: the session it runs in and the [`Profile`]
//! chosen from it, resolved once in `main` and handed down.
//!
//! The environment is read here and nowhere else. The HUD is started by
//! gnome-shell's extension or by `myna-hud-host`, both inside the session, so
//! its own environment names the desktop, unlike the snap daemon's.

use myna_platform::{Profile, Session, SessionEnv};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Platform {
    pub session: Session,
    pub profile: Profile,
}

impl Platform {
    /// `MYNA_PLATFORM` overrides the profile for tests; a value naming no
    /// profile is reported and read as the generic one.
    pub fn select(env: &SessionEnv) -> Self {
        let profile = Profile::select(env).unwrap_or_else(|error| {
            myna_core::info_log!("hud-platform", "{error}");
            Profile::Generic
        });
        Self {
            session: Session::detect(env),
            profile,
        }
    }

    pub fn current() -> Self {
        Self::select(&SessionEnv::from_process())
    }
}

/// The one GDK backend a process in this session can open, or `None` when
/// the session is unknown and GDK is left to choose.
pub fn backend_for(kind: myna_platform::SessionKind) -> Option<&'static str> {
    match kind {
        myna_platform::SessionKind::Wayland => Some("wayland"),
        myna_platform::SessionKind::X11 => Some("x11"),
        myna_platform::SessionKind::Unknown => None,
    }
}

/// Says which of the variables GDK reads to find a display were missing,
/// when it found none.
#[expect(
    clippy::print_stderr,
    reason = "a HUD with no display has only stderr to say why"
)]
pub fn log_missing_display() {
    eprintln!(
        "{}",
        missing_display(|name| std::env::var(name).ok(), std::path::Path::exists)
    );
}

fn missing_display(
    var: impl Fn(&str) -> Option<String>,
    exists: impl Fn(&std::path::Path) -> bool,
) -> String {
    let show = |name: &str| var(name).unwrap_or_else(|| "unset".into());
    let socket = var("WAYLAND_DISPLAY")
        .map(|display| exists(&std::path::Path::new(&show("XDG_RUNTIME_DIR")).join(display)));
    format!(
        "myna-hud: no display (WAYLAND_DISPLAY={} socket_exists={socket:?} DISPLAY={} XDG_RUNTIME_DIR={})",
        show("WAYLAND_DISPLAY"),
        show("DISPLAY"),
        show("XDG_RUNTIME_DIR"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(vars: &[(&str, &str)]) -> SessionEnv {
        SessionEnv::from_vars(|name| {
            vars.iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| (*value).to_owned())
        })
    }

    #[test]
    fn a_missing_display_names_each_variable_and_the_socket() {
        let vars = |name: &str| match name {
            "WAYLAND_DISPLAY" => Some("wayland-0".to_owned()),
            "XDG_RUNTIME_DIR" => Some("/run/user/1000".to_owned()),
            _ => None,
        };
        let seen = std::cell::RefCell::new(Vec::new());
        let line = missing_display(vars, |path| {
            seen.borrow_mut().push(path.to_owned());
            false
        });
        assert_eq!(
            line,
            "myna-hud: no display (WAYLAND_DISPLAY=wayland-0 socket_exists=Some(false) \
             DISPLAY=unset XDG_RUNTIME_DIR=/run/user/1000)"
        );
        assert_eq!(
            seen.into_inner(),
            [std::path::PathBuf::from("/run/user/1000/wayland-0")]
        );
        let none = missing_display(|_| None, |_| true);
        assert!(none.contains("socket_exists=None"), "{none}");
    }

    #[test]
    fn a_wayland_session_never_opens_the_x11_backend() {
        let wayland = Platform::select(&env(&[
            ("XDG_CURRENT_DESKTOP", "ubuntu:GNOME"),
            ("WAYLAND_DISPLAY", "wayland-0"),
            ("DISPLAY", ":0"),
        ]));
        assert_eq!(backend_for(wayland.session.kind), Some("wayland"));
        let x11 = Platform::select(&env(&[("XDG_CURRENT_DESKTOP", "XFCE"), ("DISPLAY", ":0")]));
        assert_eq!(backend_for(x11.session.kind), Some("x11"));
        assert_eq!(backend_for(Platform::select(&env(&[])).session.kind), None);
    }

    #[test]
    fn the_profile_follows_the_session() {
        let xfce = Platform::select(&env(&[("XDG_CURRENT_DESKTOP", "XFCE"), ("DISPLAY", ":0")]));
        assert_eq!(xfce.profile, Profile::Xfce);
        assert_eq!(xfce.session.kind, myna_platform::SessionKind::X11);
    }

    #[test]
    fn a_bad_override_is_generic_not_a_fallback_to_the_desktop() {
        let platform = Platform::select(&env(&[
            ("XDG_CURRENT_DESKTOP", "GNOME"),
            ("MYNA_PLATFORM", "cinnamon"),
        ]));
        assert_eq!(platform.profile, Profile::Generic);
    }
}
