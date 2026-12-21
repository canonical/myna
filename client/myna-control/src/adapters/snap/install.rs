//! What snapd is asked to install: the channel, the request lines and the
//! store's answers that may change (`provider_install` follows the change).

use crate::ports::SystemConfiguratorError;

/// The client snap.
pub const MYNA_SNAP: &str = "myna";

/// The channel every install of a Myna snap asks for: the deb decides it
/// (`data/snap-channels`, by the PPA it is built for), so Settings and the
/// snaps it installs come from one build.
pub const INSTALL_CHANNEL: &str = env!("MYNA_SNAP_CHANNEL");

/// `snap install`'s word for [`INSTALL_CHANNEL`], the only one the set-up
/// executor accepts.
pub const INSTALL_FLAG: &str = concat!("--channel=", env!("MYNA_SNAP_CHANNEL"));

/// How a failure report names the request that installs `snap`.
pub fn install_request(snap: &str) -> String {
    match snap.split_once('+') {
        Some((snap, component)) => {
            format!("POST /v2/snaps/{snap} (install {component}, {INSTALL_CHANNEL})")
        }
        None => format!("POST /v2/snaps/{snap} (install, {INSTALL_CHANNEL})"),
    }
}

/// How a failure report names the request that installs components of
/// `snap`.
pub fn components_request(snap: &str) -> String {
    format!("POST /v2/snaps/{snap} (install components)")
}

/// How a failure report names the request that aborts snapd's change.
pub fn abort_request(change_id: &str) -> String {
    format!("POST /v2/changes/{change_id} (abort)")
}

/// How every store error line starts in the journal.
pub const STORE_ERROR_PREFIX: &str = "myna-config: store: ";

/// A store answer snapd gave up on, as it words one: `got unexpected HTTP
/// status code 408 via GET to "https://api.snapcraft.io/..."`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoreError {
    pub status: u16,
    pub method: String,
    pub url: String,
}

impl StoreError {
    pub fn find(text: &str) -> Option<Self> {
        let (_, rest) = text.split_once("got unexpected HTTP status code ")?;
        let (status, rest) = rest.split_once(" via ")?;
        let (method, rest) = rest.split_once(" to \"")?;
        let (url, _) = rest.split_once('"')?;
        Some(Self {
            status: status.parse().ok()?,
            method: method.to_owned(),
            url: url.to_owned(),
        })
    }

    /// The store may answer otherwise when asked again.
    pub fn transient(&self) -> bool {
        matches!(self.status, 408 | 429 | 500..=599)
    }

    /// One journal line per store failure, kept as evidence of the store's
    /// availability.
    pub fn evidence(&self, snap: &str, retrying: bool) -> String {
        let next = if retrying { "retrying" } else { "giving up" };
        format!(
            "{STORE_ERROR_PREFIX}HTTP {} from {} {} installing {snap}; {next}",
            self.status, self.method, self.url
        )
    }
}

/// The store error a failed install carries, if any.
pub fn store_error(outcome: &Result<(), SystemConfiguratorError>) -> Option<StoreError> {
    match outcome {
        Err(SystemConfiguratorError::Execution { message, .. }) => StoreError::find(message),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TIMEOUT: &str = "- Fetch and check assertions for snap \"myna\" (37) (cannot fetch \
        assertion: got unexpected HTTP status code 408 via GET to \"https://api.snapcraft.io/v2/x\")";

    #[test]
    fn snapds_wording_of_a_store_answer_is_read() {
        let error = StoreError::find(TIMEOUT).unwrap();
        assert_eq!(
            error,
            StoreError {
                status: 408,
                method: "GET".to_owned(),
                url: "https://api.snapcraft.io/v2/x".to_owned(),
            }
        );
        assert_eq!(
            error.evidence("myna", true),
            "myna-config: store: HTTP 408 from GET https://api.snapcraft.io/v2/x installing myna; retrying"
        );
        assert_eq!(StoreError::find("cannot perform the following tasks"), None);
    }

    #[test]
    fn only_answers_that_may_change_are_transient() {
        let status = |status| StoreError {
            status,
            method: String::new(),
            url: String::new(),
        };
        for code in [408, 429, 500, 502, 503, 504] {
            assert!(status(code).transient(), "{code}");
        }
        for code in [400, 401, 403, 404] {
            assert!(!status(code).transient(), "{code}");
        }
    }
}
