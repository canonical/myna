//! Installing a provider as Install more models does: one request to the
//! runtime as the user, whose authorization prompt is the only question, then
//! its activity followed to the end. A model's component download runs inside
//! that same activity, so following it covers the model too.
//!
//! GTK-free: the caller supplies the sleep between reads.

use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use crate::activity::{Activity, ActivityState};
use crate::command::CancellationToken;
use crate::ports::SystemConfiguratorError;
use crate::runtime::PackageRuntime;

/// Failed reads in a row, a second apart, that end following: the runtime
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
    /// Stopped following; the runtime's change carries on.
    Cancelled,
    /// the runtime finished the change without doing it.
    Failed(String),
    /// The change could not be read.
    Unreadable(String),
}

/// Install `provider` and follow its change to the end. `report` hears each new
/// download percentage, measured against at least `expected_bytes`, which
/// never goes down, and none while no download runs.
#[expect(
    clippy::print_stderr,
    reason = "emits the runtime's failure evidence lines verbatim to stderr for journal evidence"
)]
pub async fn install(
    runtime: &dyn PackageRuntime,
    provider: &str,
    expected_bytes: u64,
    follow: &Follow<'_>,
    report: &dyn Fn(Option<u8>),
) -> Result<(), SystemConfiguratorError> {
    let outcome = install_once(runtime, provider, expected_bytes, follow, report).await;
    let Some(line) = outcome
        .as_ref()
        .err()
        .and_then(|error| runtime.failure_evidence(error, provider, true))
    else {
        return outcome;
    };
    eprintln!("{line}");
    let outcome = install_once(runtime, provider, expected_bytes, follow, report).await;
    if let Some(line) = outcome
        .as_ref()
        .err()
        .and_then(|error| runtime.failure_evidence(error, provider, false))
    {
        eprintln!("{line}");
    }
    outcome
}

async fn install_once(
    runtime: &dyn PackageRuntime,
    provider: &str,
    expected_bytes: u64,
    follow: &Follow<'_>,
    report: &dyn Fn(Option<u8>),
) -> Result<(), SystemConfiguratorError> {
    let Some(change_id) = runtime
        .install_provider(provider, follow.cancellation.clone())
        .await?
    else {
        return Ok(());
    };
    follow_change(runtime, &change_id, expected_bytes, follow, report)
        .await
        .map_err(|failure| match failure {
            ChangeFailure::Cancelled => SystemConfiguratorError::Cancelled,
            ChangeFailure::Failed(message) => SystemConfiguratorError::request_execution(
                runtime.install_request(provider),
                Some(202),
                message,
            ),
            ChangeFailure::Unreadable(message) => SystemConfiguratorError::request_execution(
                runtime.activity_request(&change_id),
                None,
                message,
            ),
        })
}

/// Follow change `change_id` until the runtime is done with it, whoever started it.
pub async fn follow_change(
    runtime: &dyn PackageRuntime,
    change_id: &str,
    expected_bytes: u64,
    follow: &Follow<'_>,
    report: &dyn Fn(Option<u8>),
) -> Result<(), ChangeFailure> {
    let shown = std::cell::Cell::new(None);
    let highest = std::cell::Cell::new(0);
    follow_change_observed(runtime, change_id, follow, &|change| {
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
    runtime: &dyn PackageRuntime,
    change_id: &str,
    follow: &Follow<'_>,
    observe: &dyn Fn(&Activity),
) -> Result<(), ChangeFailure> {
    let mut unreadable = 0;
    loop {
        if follow.cancellation.is_cancelled() {
            return Err(ChangeFailure::Cancelled);
        }
        let change = match runtime
            .activity(change_id, follow.cancellation.clone())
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
            return match (change.err(), change.state()) {
                (Some(err), _) => Err(ChangeFailure::Failed(err.to_owned())),
                (None, ActivityState::Done) => Ok(()),
                (None, state) => Err(ChangeFailure::Failed(format!(
                    "the change ended as {state}"
                ))),
            };
        }
        observe(&change);
        (follow.sleep)(follow.interval).await;
    }
}
