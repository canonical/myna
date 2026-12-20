use myna_platform::components::{Blocker, ComponentStatus};

/// The GNOME Shell extension, as the myna-config deb (and Ubuntu's
/// `gnome-shell-ubuntu-extensions` on Stonking) ships it.
pub const SHELL_EXTENSION_UUID: &str = "myna-shell@canonical.com";

/// How gnome-shell runs an extension (`GetExtensionInfo`'s `state`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExtensionRun {
    Enabled,
    /// Disabled, or initialized and never enabled.
    Disabled,
    /// Not running because the user turned all extensions off.
    TurnedOff,
    /// Errored, uninstalled, or a state this code does not know: enabling
    /// it would not run it.
    Failed,
    /// Out of date: its `shell-version` lacks the running gnome-shell.
    OutOfDate,
    /// Not running, and the administrator locked `enabled-extensions`.
    Locked,
}

/// What gnome-shell reports for an extension it knows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExtensionInfo {
    /// Installed under a system data directory rather than the user's.
    pub system: bool,
    pub run: ExtensionRun,
}

/// What the user's `org.gnome.shell` settings say of the extension: all
/// there is to go by for a copy gnome-shell has not scanned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExtensionListing {
    /// In `enabled-extensions` and not in `disabled-extensions`.
    Enabled,
    /// Not listed, and the user may list it.
    Unlisted,
    /// Not listed, and the administrator locked the lists.
    Locked,
    /// `disable-user-extensions` holds every extension off.
    TurnedOff,
    /// No `org.gnome.shell` schema, so no gnome-shell to run it.
    Unknown,
}

/// Which copies of the extension are on disk.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ExtensionCopies {
    /// Under a system data dir: the myna-config deb's copy, or Ubuntu's on
    /// Stonking.
    pub system: bool,
    /// Under the user's data dir, as the development tree installs it.
    pub user: bool,
}

/// Classify the extension. Only a system copy counts: the user copy the
/// development tree installs is not what ships. `listing` decides only for a
/// system copy gnome-shell has not scanned.
pub fn extension_state(
    reported: Option<ExtensionInfo>,
    on_disk: ExtensionCopies,
    listing: ExtensionListing,
) -> ComponentStatus {
    match reported {
        Some(ExtensionInfo {
            system: true,
            run: ExtensionRun::Enabled,
        }) => ComponentStatus::Active,
        Some(ExtensionInfo {
            system: true,
            run: ExtensionRun::Disabled,
        }) => ComponentStatus::Inactive,
        Some(ExtensionInfo {
            system: true,
            run: ExtensionRun::TurnedOff,
        }) => ComponentStatus::Blocked(Blocker::TurnedOff),
        Some(ExtensionInfo {
            system: true,
            run: ExtensionRun::Failed,
        }) => ComponentStatus::Failed,
        Some(ExtensionInfo {
            system: true,
            run: ExtensionRun::OutOfDate,
        }) => ComponentStatus::Blocked(Blocker::Incompatible),
        Some(ExtensionInfo {
            system: true,
            run: ExtensionRun::Locked,
        }) => ComponentStatus::Blocked(Blocker::Locked),
        _ if on_disk.system && on_disk.user => ComponentStatus::Blocked(Blocker::Shadowed),
        _ if on_disk.system => match listing {
            ExtensionListing::Enabled => ComponentStatus::ActiveAfterRelogin,
            ExtensionListing::Unlisted => ComponentStatus::NeedsRelogin,
            ExtensionListing::Locked => ComponentStatus::Blocked(Blocker::Locked),
            ExtensionListing::TurnedOff => ComponentStatus::Blocked(Blocker::TurnedOff),
            ExtensionListing::Unknown => ComponentStatus::Unavailable,
        },
        _ => ComponentStatus::Unavailable,
    }
}

/// Which copy of the extension gnome-shell runs, named by where it lives.
/// Diagnostics shows this, never the path itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExtensionCopy {
    /// `/usr/share/gnome/gnome-shell/extensions`, from the myna-config deb.
    MynaConfigPackage,
    /// `/usr/share/gnome-shell/extensions`, from Ubuntu's own package.
    UbuntuPackage,
    /// `/usr/share/ubuntu/gnome-shell/extensions`, a development override
    /// that shadows both packages.
    DevelopmentOverride,
    /// The user's data dir, as the development tree installs it.
    UserCopy,
    /// Any other directory.
    OtherSystemCopy,
}

impl ExtensionCopy {
    /// Classify the extension directory gnome-shell reported.
    pub fn of(path: &std::path::Path, user_data_dir: &std::path::Path) -> Self {
        let under = |dir: &std::path::Path| path.starts_with(dir.join("gnome-shell/extensions"));
        if under(user_data_dir) {
            Self::UserCopy
        } else if under(std::path::Path::new("/usr/share/gnome")) {
            Self::MynaConfigPackage
        } else if under(std::path::Path::new("/usr/share/ubuntu")) {
            Self::DevelopmentOverride
        } else if under(std::path::Path::new("/usr/share")) {
            Self::UbuntuPackage
        } else {
            Self::OtherSystemCopy
        }
    }
}

/// What Diagnostics says about the extension.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExtensionReport {
    /// No gnome-shell answered.
    NoShell,
    /// gnome-shell knows no extension by this uuid.
    NotInstalled,
    /// A system copy installed since login, which gnome-shell has not
    /// scanned; `at_next_login` when the user's settings will start it then.
    SinceLogin { at_next_login: bool },
    Known {
        /// gnome-shell's own state name, such as `active` or `error`.
        state: String,
        copy: ExtensionCopy,
        /// The running copy's `version`, when gnome-shell says.
        version: Option<String>,
        /// What the myna-config package installed is a different copy, which
        /// gnome-shell starts at the next login.
        superseded: bool,
        /// gnome-shell's error for an extension in the error state. Error
        /// text: may name paths, redact before showing it.
        error: Option<String>,
    },
}
