//! The `<snap>.toggle` app earlier releases bound to the dictation key.

const SNAP: &str = "myna";

/// The command a daemon that publishes `Shortcut` binds: the snap's app that
/// pokes the control socket.
pub(crate) fn toggle_command() -> String {
    format!("/snap/bin/{SNAP}.toggle")
}

/// Whether `program` with no arguments is that app, in any revision's name.
pub(crate) fn is_toggle_app(program: &str) -> bool {
    program
        .strip_prefix("/snap/bin/")
        .and_then(|app| app.strip_suffix(".toggle"))
        .is_some_and(|snap| snap == SNAP || snap.starts_with(&format!("{SNAP}_")))
}
