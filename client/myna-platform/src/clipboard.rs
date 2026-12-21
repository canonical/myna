//! Clipboard: replacing the desktop's CLIPBOARD selection from a process
//! that is not focused.
//!
//! A [`Clipboard`] resolves once the desktop holds the text, so the caller
//! can say honestly whether it landed. Which words to show the user for a
//! failure stays with the caller.

use async_trait::async_trait;

use crate::Profile;

/// Why the clipboard was not replaced.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ClipboardError {
    /// Nothing on this desktop can take the text: the component that owns
    /// the clipboard is absent, not running, or did not answer in time.
    #[error("no clipboard owner is available: {0}")]
    Unavailable(String),
    /// A component answered but the desktop would not hold the text.
    #[error("the clipboard refused the text: {0}")]
    Refused(String),
}

#[async_trait]
pub trait Clipboard: Send + Sync {
    /// Replace the CLIPBOARD selection with `text`, which arrives intact:
    /// line breaks, unicode and lines that begin with a dot included.
    /// Blank text leaves the clipboard as it is and succeeds.
    async fn set_text(&self, text: &str) -> Result<(), ClipboardError>;
}

/// The piece of a desktop that owns the clipboard for Myna: a process in
/// the user's session, never the daemon, which is confined and unfocused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Host {
    /// GNOME Shell's extension, which sets the selection from inside the
    /// compositor.
    ShellExtension,
    /// The status surface process, an X11 client that owns the selection.
    /// On Plasma it is the HUD's Xwayland connection, which `KWin` bridges to
    /// Wayland clients.
    StatusSurface,
}

/// Who owns the clipboard on `profile`, or `None` where nothing can. An
/// unfocused Wayland client may not set the selection, so Plasma's owner
/// is the HUD's X11 connection instead.
pub fn host(profile: Profile) -> Option<Host> {
    match profile {
        Profile::Gnome => Some(Host::ShellExtension),
        Profile::Xfce | Profile::Kde => Some(Host::StatusSurface),
        Profile::Generic => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_desktops_with_an_owner_have_a_host() {
        assert_eq!(host(Profile::Gnome), Some(Host::ShellExtension));
        assert_eq!(host(Profile::Xfce), Some(Host::StatusSurface));
        assert_eq!(host(Profile::Kde), Some(Host::StatusSurface));
        assert_eq!(host(Profile::Generic), None);
    }
}
