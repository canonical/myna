//! Installing a snap as Install more models does: one request to snapd as the
//! user, whose polkit prompt is the only question, then its change followed
//! to the end. A model's component download runs inside that same change, so
//! following it covers the model too.
//!
//! GTK-free: the caller supplies the sleep between reads.

use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use crate::command::CancellationToken;
use crate::ports::{SystemConfigurator, SystemConfiguratorError};
use crate::snap_changes::ChangeInProgress;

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
fn store_error(outcome: &Result<(), SystemConfiguratorError>) -> Option<StoreError> {
    match outcome {
        Err(SystemConfiguratorError::Execution { message, .. }) => StoreError::find(message),
        _ => None,
    }
}

/// Failed reads in a row, a second apart, that end following: snapd
/// restarting mid-install is not the install failing.
const UNREADABLE_READS: u32 = 10;

/// How a change is followed.
pub struct Follow<'a> {
    pub interval: Duration,
    pub sleep: &'a dyn Fn(Duration) -> Pin<Box<dyn Future<Output = ()>>>,
    pub cancellation: CancellationToken,
}

impl std::fmt::Debug for Follow<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Follow").finish_non_exhaustive()
    }
}

/// Why following a change ended short of success.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChangeFailure {
    /// Stopped following; snapd's change carries on.
    Cancelled,
    /// snapd finished the change without doing it.
    Failed(String),
    /// The change could not be read.
    Unreadable(String),
}

/// Install `snap` and follow its change to the end. `report` hears each new
/// download percentage, measured against at least `expected_bytes`, which
/// never goes down, and none while no download runs.
#[expect(
    clippy::print_stderr,
    reason = "emits STORE_ERROR_PREFIX lines verbatim to stderr for journal evidence"
)]
pub async fn install(
    configurator: &dyn SystemConfigurator,
    snap: &str,
    expected_bytes: u64,
    follow: &Follow<'_>,
    report: &dyn Fn(Option<u8>),
) -> Result<(), SystemConfiguratorError> {
    let outcome = install_once(configurator, snap, expected_bytes, follow, report).await;
    let Some(error) = store_error(&outcome).filter(StoreError::transient) else {
        return outcome;
    };
    eprintln!("{}", error.evidence(snap, true));
    let outcome = install_once(configurator, snap, expected_bytes, follow, report).await;
    if let Some(error) = store_error(&outcome) {
        eprintln!("{}", error.evidence(snap, false));
    }
    outcome
}

async fn install_once(
    configurator: &dyn SystemConfigurator,
    snap: &str,
    expected_bytes: u64,
    follow: &Follow<'_>,
    report: &dyn Fn(Option<u8>),
) -> Result<(), SystemConfiguratorError> {
    let Some(change_id) = configurator
        .install_snap(snap, follow.cancellation.clone())
        .await?
    else {
        return Ok(());
    };
    follow_change(configurator, &change_id, expected_bytes, follow, report)
        .await
        .map_err(|failure| match failure {
            ChangeFailure::Cancelled => SystemConfiguratorError::Cancelled,
            ChangeFailure::Failed(message) => {
                SystemConfiguratorError::snapd_execution(install_request(snap), Some(202), message)
            }
            ChangeFailure::Unreadable(message) => SystemConfiguratorError::snapd_execution(
                format!("GET /v2/changes/{change_id}"),
                None,
                message,
            ),
        })
}

/// Follow change `change_id` until snapd is done with it, whoever started it.
pub async fn follow_change(
    configurator: &dyn SystemConfigurator,
    change_id: &str,
    expected_bytes: u64,
    follow: &Follow<'_>,
    report: &dyn Fn(Option<u8>),
) -> Result<(), ChangeFailure> {
    let shown = std::cell::Cell::new(None);
    let highest = std::cell::Cell::new(0);
    follow_change_observed(configurator, change_id, follow, &|change| {
        let percent = change
            .download_percent(expected_bytes)
            .map(|percent| percent.max(highest.get()));
        highest.set(percent.unwrap_or(highest.get()));
        if percent != shown.get() {
            shown.set(percent);
            report(percent);
        }
    })
    .await
}

/// Follow a change like [`follow_change`], handing `observe` each read of it
/// while it runs.
pub async fn follow_change_observed(
    configurator: &dyn SystemConfigurator,
    change_id: &str,
    follow: &Follow<'_>,
    observe: &dyn Fn(&ChangeInProgress),
) -> Result<(), ChangeFailure> {
    let mut unreadable = 0;
    loop {
        if follow.cancellation.is_cancelled() {
            return Err(ChangeFailure::Cancelled);
        }
        let change = match configurator
            .snap_change(change_id, follow.cancellation.clone())
            .await
        {
            Ok(change) => change,
            Err(message) => {
                unreadable += 1;
                if unreadable == UNREADABLE_READS {
                    return Err(ChangeFailure::Unreadable(message));
                }
                (follow.sleep)(follow.interval).await;
                continue;
            }
        };
        unreadable = 0;
        if change.ready() {
            return match (change.err(), change.status()) {
                (Some(err), _) => Err(ChangeFailure::Failed(err.to_owned())),
                (None, "Done") => Ok(()),
                (None, status) => Err(ChangeFailure::Failed(format!(
                    "snapd ended the change as {status}"
                ))),
            };
        }
        observe(&change);
        (follow.sleep)(follow.interval).await;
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
