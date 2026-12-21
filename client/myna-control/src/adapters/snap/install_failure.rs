//! Why an install ended without the model, as the page says it: the cause
//! snapd's report names, and what the person can do about it.

use super::install::StoreError;
use crate::ports::SystemConfiguratorError;

/// What went wrong, as far as snapd's words tell.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Cause {
    /// The disk has no room for the download or the mount.
    Disk,
    /// snapd itself does not answer: restarting, or not running.
    Snapd,
    /// The store answered with an error that may pass.
    Store(u16),
    /// The store, or the way to it, did not answer.
    Network,
    /// snapd undid the change.
    Undone,
    /// The snap was installed from a file, so snapd cannot fetch its
    /// components from the store.
    LocalBuild,
    Other,
}

const DISK: &[&str] = &["no space left", "not enough space", "not enough free"];
const SNAPD: &[&str] = &[
    "cannot communicate with server",
    "snapd.socket",
    "snapd is not running",
];
const NETWORK: &[&str] = &[
    "unable to contact snap store",
    "dial tcp",
    "no such host",
    "network is unreachable",
    "no route to host",
    "connection reset",
    "connection refused",
    "client.timeout",
    "deadline exceeded",
    "i/o timeout",
    "tls handshake",
    "temporary failure in name resolution",
    "cannot get nonce from store",
    "unexpected eof",
];
const LOCAL_BUILD: &[&str] = &["unknown to the store"];
const UNDONE: &[&str] = &["undone", "aborted", "undid"];

/// The cause snapd's `report` names. Disk first, since a full disk also
/// breaks what writes after it; snapd's silence before the network, since
/// its socket error names no host.
pub fn classify(report: &str) -> Cause {
    let text = report.to_lowercase();
    let names = |words: &[&str]| words.iter().any(|word| text.contains(word));
    if names(DISK) {
        return Cause::Disk;
    }
    if names(SNAPD) {
        return Cause::Snapd;
    }
    if names(LOCAL_BUILD) {
        return Cause::LocalBuild;
    }
    if let Some(error) = StoreError::find(report).filter(StoreError::transient) {
        return Cause::Store(error.status);
    }
    if names(NETWORK) {
        return Cause::Network;
    }
    if names(UNDONE) {
        return Cause::Undone;
    }
    Cause::Other
}

/// The cause a failed set-up carries.
pub fn cause_of(error: &SystemConfiguratorError) -> Cause {
    match error {
        SystemConfiguratorError::Cancelled => Cause::Other,
        SystemConfiguratorError::AuthorizationDenied { message, .. }
        | SystemConfiguratorError::ValuesRejected { message, .. }
        | SystemConfiguratorError::Execution { message, .. } => classify(message),
    }
}

impl Cause {
    /// What to do about it; every cause ends in a way on.
    pub fn advice(&self) -> String {
        match self {
            Self::Disk => gettextrs::gettext(
                "There is not enough free disk space. Free some space, then try again with the button above.",
            ),
            Self::Snapd => gettextrs::gettext(
                "The snap service did not answer. Wait a moment, then try again with the button above.",
            ),
            Self::Store(status) => {
                // TRANSLATORS: {status} is an HTTP status code, such as 503.
                gettextrs::gettext(
                    "The snap store had a problem (HTTP {status}). Wait a few minutes, then try again with the button above.",
                )
                .replace("{status}", &status.to_string())
            }
            Self::Network => gettextrs::gettext(
                "The snap store could not be reached. Check your internet connection, then try again with the button above.",
            ),
            Self::Undone => {
                gettextrs::gettext("The system undid the install. Try again with the button above.")
            }
            Self::LocalBuild => gettextrs::gettext(
                "This is a local build, not the store's, so the store cannot add to it. Install the store build of the snap, then try again.",
            ),
            Self::Other => gettextrs::gettext(
                "Try again with the button above. If it fails again, the log has the details.",
            ),
        }
    }
}

/// The line that stays under the button after a failure: what failed, then
/// what to do.
pub fn note(heading: &str, cause: &Cause) -> String {
    // TRANSLATORS: {failure} is what failed, such as "Installing the speech-to-text model failed", and {advice} what to do about it.
    gettextrs::gettext("{failure}. {advice}")
        .replace("{failure}", heading)
        .replace("{advice}", &cause.advice())
}

#[cfg(test)]
mod tests {
    use super::*;

    // What snapd and the snap command said, as the store incident log and
    // the CI runs recorded them.
    const ASSERTIONS_408: &str = "error: cannot perform the following tasks:\n- Fetch and check assertions for snap \"myna\" (37) (cannot fetch assertion: got unexpected HTTP status code 408 via GET to \"https://api.snapcraft.io/v2/x\")";
    const STORE_503: &str = "- Fetch and check assertions for snap \"myna-whisper\" (27) (cannot fetch assertion: got unexpected HTTP status code 503 via GET to \"https://api.snapcraft.io/v2/x\")";

    #[test]
    fn what_snapd_and_the_store_said_names_its_cause() {
        let cases = [
            ("error: unable to contact snap store", Cause::Network),
            (
                "Download snap \"snapd\" (28254) (dial tcp 185.125.188.54:443: connect: connection refused)",
                Cause::Network,
            ),
            (
                "Download snap \"gnome-46-2404\" (177) (read tcp 10.0.0.2:5->1.2.3.4:443: read: connection reset by peer)",
                Cause::Network,
            ),
            (
                "Get \"https://api.snapcraft.io/v2/assertions/x\": context deadline exceeded (Client.Timeout exceeded while awaiting headers)",
                Cause::Network,
            ),
            (
                "cannot install components for a snap that is unknown to the store",
                Cause::LocalBuild,
            ),
            (ASSERTIONS_408, Cause::Store(408)),
            (STORE_503, Cause::Store(503)),
            (
                "cannot communicate with server: Post \"http://localhost/v2/snaps/x\": dial unix /run/snapd.socket: connect: no such file or directory",
                Cause::Snapd,
            ),
            (
                "- Download component (write /var/lib/snapd/cache/x: no space left on device)",
                Cause::Disk,
            ),
            ("change finished in status \"Undone\"", Cause::Undone),
            (
                "cannot install \"myna\": feature flag validation failed",
                Cause::Other,
            ),
            (
                "cannot perform the following tasks:\n- Run install hook",
                Cause::Other,
            ),
        ];
        for (report, cause) in cases {
            assert_eq!(classify(report), cause, "{report}");
        }
    }

    #[test]
    fn a_missing_disk_wins_over_the_network_words_around_it() {
        assert_eq!(
            classify("dial tcp ok; write x: no space left on device"),
            Cause::Disk
        );
    }

    #[test]
    fn every_cause_says_how_to_go_on() {
        for cause in [
            Cause::Disk,
            Cause::Snapd,
            Cause::Store(503),
            Cause::Network,
            Cause::Undone,
            Cause::LocalBuild,
            Cause::Other,
        ] {
            assert!(
                cause.advice().to_lowercase().contains("try again"),
                "{cause:?}"
            );
        }
        assert!(Cause::Store(503).advice().contains("503"));
    }

    #[test]
    fn the_note_names_what_failed_then_what_to_do() {
        assert_eq!(
            note(
                "Installing the speech-to-text model failed",
                &Cause::Network
            ),
            "Installing the speech-to-text model failed. The snap store could not be reached. Check your internet connection, then try again with the button above."
        );
    }
}
