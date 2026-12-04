//! Where a desktop shows live captions.

use crate::Profile;

/// The surface the captions are drawn on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Surface {
    /// The desktop's own shell draws them above every window, from what the
    /// daemon publishes; nothing is launched.
    Shell,
    /// An ordinary window of the captions application.
    Window,
}

impl Profile {
    /// The surface this profile shows captions on.
    pub fn captions_surface(self) -> Surface {
        match self {
            Self::Gnome => Surface::Shell,
            Self::Xfce | Self::Kde | Self::Generic => Surface::Window,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_gnome_draws_captions_in_the_shell() {
        let shell: Vec<_> = Profile::ALL
            .into_iter()
            .filter(|p| p.captions_surface() == Surface::Shell)
            .collect();
        assert_eq!(shell, [Profile::Gnome]);
    }
}
