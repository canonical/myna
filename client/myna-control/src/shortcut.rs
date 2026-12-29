//! The dictation shortcut as Myna Settings sees it, without GTK.
//!
//! The key is a desktop shortcut that calls the daemon's `Toggle` over
//! D-Bus.

/// The key setup installs.
pub const DEFAULT_ACCELERATOR: &str = "<Super>j";

pub use myna_platform_linux::activation::commands::{
    TOGGLE_COMMAND, command, is_myna_command, is_setup_id, is_toggle_command, setup_command,
    setup_of_command,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShortcutState {
    /// The desktop has no shortcut Myna can manage.
    Unsupported,
    /// Nothing owns the daemon's bus name.
    NotRunning,
    /// No desktop shortcut is installed.
    Unbound,
    /// The desktop shortcut's accelerator, such as `<Super>j`.
    Bound(String),
}

impl ShortcutState {
    /// `supported` is whether the desktop has a shortcut backend; `owned` is
    /// whether the bus name has an owner; `binding` is the desktop shortcut's
    /// accelerator, when one is installed.
    pub fn observe(supported: bool, owned: bool, binding: Option<&str>) -> Self {
        match (owned, binding) {
            _ if !supported => Self::Unsupported,
            (false, _) => Self::NotRunning,
            (true, Some(binding)) if !binding.trim().is_empty() => Self::Bound(binding.to_owned()),
            (true, _) => Self::Unbound,
        }
    }
}

/// The state of a shortcut the desktop's portal owns, from the daemon's
/// `Setup` JSON: `None` when the portal cannot be used (the desktop has no
/// backend, or the text says nothing), which leaves the key to the user's own
/// command. A bound key shows the description the desktop gave it.
pub fn observe_portal(owned: bool, setup: &str) -> Option<ShortcutState> {
    let setup: serde_json::Value = serde_json::from_str(setup).ok()?;
    let state = match setup.get("shortcut")?.as_str()? {
        "bound" => {
            let key = setup.get("trigger").and_then(serde_json::Value::as_str);
            // GNOME words it "Press <Super>t".
            let key = key.unwrap_or_default();
            ShortcutState::Bound(key.strip_prefix("Press ").unwrap_or(key).to_owned())
        }
        "unbound" | "pending" | "declined" => ShortcutState::Unbound,
        _ => return None,
    };
    Some(if owned {
        state
    } else {
        ShortcutState::NotRunning
    })
}

/// What finishing setup does about the key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DefaultKey {
    /// The daemon is not running yet.
    Wait,
    /// Install [`DEFAULT_ACCELERATOR`].
    Install,
    /// Leave the key alone: a key the user already has, or one another
    /// shortcut holds, is theirs.
    Leave,
}

/// Decide [`DefaultKey`] from the observed state and whether the desktop can
/// take the default key without a conflict.
pub fn default_key(state: &ShortcutState, available: bool) -> DefaultKey {
    match state {
        ShortcutState::NotRunning => DefaultKey::Wait,
        ShortcutState::Unbound if available => DefaultKey::Install,
        ShortcutState::Unsupported | ShortcutState::Bound(_) | ShortcutState::Unbound => {
            DefaultKey::Leave
        }
    }
}

/// What a surface's shortcut button does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ButtonAction {
    Nothing,
    /// Capture a new key in place.
    Capture,
    /// Stop a capture in place, keeping the key there was.
    CancelCapture,
}

/// Decide [`ButtonAction`]; `capturing` is a surface doing so now.
pub fn button_action(state: &ShortcutState, capturing: bool) -> ButtonAction {
    if capturing {
        return ButtonAction::CancelCapture;
    }
    match state {
        ShortcutState::NotRunning | ShortcutState::Unsupported => ButtonAction::Nothing,
        ShortcutState::Unbound | ShortcutState::Bound(_) => ButtonAction::Capture,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_portals_setup_text_gives_the_state() {
        let bound = r#"{"shortcut":"bound","trigger":"Super+T"}"#;
        assert_eq!(
            observe_portal(true, bound),
            Some(ShortcutState::Bound("Super+T".to_owned()))
        );
        assert_eq!(
            observe_portal(true, r#"{"shortcut":"bound","trigger":"Press <Super>t"}"#),
            Some(ShortcutState::Bound("<Super>t".to_owned()))
        );
        for text in [
            r#"{"shortcut":"unbound"}"#,
            r#"{"shortcut":"pending"}"#,
            r#"{"shortcut":"declined"}"#,
        ] {
            assert_eq!(observe_portal(true, text), Some(ShortcutState::Unbound));
        }
        assert_eq!(
            observe_portal(false, bound),
            Some(ShortcutState::NotRunning)
        );
        assert_eq!(observe_portal(true, r#"{"shortcut":"unavailable"}"#), None);
        assert_eq!(observe_portal(true, "not json"), None);
        assert_eq!(observe_portal(true, "{}"), None);
    }

    #[test]
    fn every_surface_captures_in_place() {
        let bound = ShortcutState::Bound("<Super>j".to_owned());
        assert_eq!(
            button_action(&ShortcutState::Unbound, false),
            ButtonAction::Capture
        );
        assert_eq!(button_action(&bound, false), ButtonAction::Capture);
        assert_eq!(button_action(&bound, true), ButtonAction::CancelCapture);
        assert_eq!(
            button_action(&ShortcutState::NotRunning, false),
            ButtonAction::Nothing
        );
    }

    #[test]
    fn only_myna_toggle_commands_are_recognised() {
        for ours in [
            TOGGLE_COMMAND,
            "/snap/bin/myna.toggle",
            "/snap/bin/myna_dev.toggle",
            "/usr/bin/myna-desktop --toggle",
            "myna-desktop --toggle",
        ] {
            assert!(is_toggle_command(ours), "{ours}");
        }
        for theirs in [
            "",
            "xfce4-terminal",
            "/snap/bin/other.toggle",
            "/snap/bin/myna-parakeet.toggle",
            "/snap/bin/myna.toggle --extra",
            "myna-desktop --status",
            "gdbus call --session --dest org.example.Toggle",
        ] {
            assert!(!is_toggle_command(theirs), "{theirs}");
        }
    }

    #[test]
    fn a_setups_command_names_it_and_is_myna_s_but_not_the_toggle() {
        let command = setup_command("my-setup_2");
        assert!(command.ends_with(".ToggleSetup my-setup_2"), "{command}");
        assert_eq!(setup_of_command(&command).as_deref(), Some("my-setup_2"));
        assert!(is_myna_command(&command) && !is_toggle_command(&command));
        assert!(is_myna_command(TOGGLE_COMMAND) && setup_of_command(TOGGLE_COMMAND).is_none());
        for theirs in [
            format!("{TOGGLE_COMMAND}Setup "),
            format!("{TOGGLE_COMMAND}Setup A"),
            format!("{TOGGLE_COMMAND}Setup a b"),
            format!("{TOGGLE_COMMAND}Setup 'a'"),
            "rm -rf Setup a".to_owned(),
        ] {
            assert_eq!(setup_of_command(&theirs), None, "{theirs}");
        }
        assert!(!is_setup_id("") && !is_setup_id("a/b") && !is_setup_id("Up"));
    }

    #[test]
    fn a_daemon_that_predates_toggle_gets_the_control_socket() {
        assert_eq!(command(false), TOGGLE_COMMAND);
        assert_eq!(command(true), "/snap/bin/myna.toggle");
    }
}
