//! The commands Myna binds to desktop shortcuts, and which of a desktop's
//! shortcuts are Myna's own.

pub use myna_core::packaging::TOGGLE_COMMAND;

/// The command for a daemon that publishes `Shortcut`, which only daemons
/// whose `Toggle` does nothing do.
pub fn command(legacy: bool) -> String {
    if legacy {
        super::adapters::snap::toggle_command()
    } else {
        TOGGLE_COMMAND.to_owned()
    }
}

/// Whether `command` is one Myna binds to its key: the daemon's `Toggle`, an
/// older daemon's `<snap>.toggle` app, or the unpackaged `myna-desktop
/// --toggle`. A desktop that stores no name for a shortcut is searched by it.
pub fn is_toggle_command(command: &str) -> bool {
    let command = command.trim();
    if command == TOGGLE_COMMAND {
        return true;
    }
    let mut words = command.split_whitespace();
    let (Some(program), arguments) = (words.next(), words.collect::<Vec<_>>()) else {
        return false;
    };
    let snap_app = arguments.is_empty() && super::adapters::snap::is_toggle_app(program);
    let unpackaged =
        program.rsplit('/').next() == Some("myna-desktop") && arguments == ["--toggle"];
    snap_app || unpackaged
}

/// The daemon's `ToggleSetup` for setup `id`, which a setup's own keys run.
pub fn setup_command(id: &str) -> String {
    format!("{TOGGLE_COMMAND}Setup {id}")
}

/// The setup a command made by [`setup_command`] runs.
pub fn setup_of_command(command: &str) -> Option<String> {
    let id = command
        .trim()
        .strip_prefix(TOGGLE_COMMAND)?
        .strip_prefix("Setup ")?;
    is_setup_id(id).then(|| id.to_owned())
}

/// Whether `command` is one of Myna's own shortcuts', the dictation
/// toggle's or a setup's.
pub fn is_myna_command(command: &str) -> bool {
    is_toggle_command(command) || setup_of_command(command).is_some()
}

/// An id a setup's shortcut can carry into a command line and a desktop's
/// key paths unquoted: lowercase letters, digits, `-` and `_`.
pub fn is_setup_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
}
