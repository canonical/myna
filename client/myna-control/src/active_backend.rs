use std::cell::RefCell;
use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use crate::activity::ApplyProgress;
use crate::command::CancellationToken;
use crate::domain::{
    ActiveBackendState, BackendIdentity, BackendSurfaceError, CommandResult, ConnectionSnapshot,
};
use crate::operation_gate::{OperationCoordinator, OperationKind};
use crate::ports::{BackendRepository, SystemConfiguratorError};
use crate::runtime::PackageRuntime;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PrepareSwitchError {
    BackendUnavailable(BackendIdentity),
    Busy,
}

/// What one switch does: connect `selected` beside the models already
/// connected, drop any stray connection first, and restart the daemon, which
/// sees a new connection only from its next start. The order is the
/// runtime's; a plan can only say what, never in which order or how.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SwitchPlan {
    baseline: ConnectionSnapshot,
    selected: BackendIdentity,
    strays: Vec<BackendIdentity>,
    connects: bool,
}

impl SwitchPlan {
    /// Connect `selected` beside the models already connected, which every
    /// other setup may be running on, then restart Myna, which sees a new
    /// connection only from its next start. Nothing to do when it is
    /// connected. A stray connection (no model) goes.
    pub fn new(
        snapshot: &ConnectionSnapshot,
        selected: BackendIdentity,
    ) -> Result<Self, PrepareSwitchError> {
        if !snapshot.backends().contains(&selected) {
            return Err(PrepareSwitchError::BackendUnavailable(selected));
        }

        let connects = !snapshot.connected().contains(&selected);
        let strays = if connects {
            snapshot.strays().to_vec()
        } else {
            Vec::new()
        };
        Ok(Self {
            baseline: snapshot.clone(),
            selected,
            strays,
            connects,
        })
    }

    pub fn baseline(&self) -> &ConnectionSnapshot {
        &self.baseline
    }

    pub fn selected(&self) -> &BackendIdentity {
        &self.selected
    }

    /// The stray connections (no model) the switch drops first.
    pub fn strays(&self) -> &[BackendIdentity] {
        &self.strays
    }

    /// Whether `selected` is connected by this plan, and Myna restarted.
    pub fn connects(&self) -> bool {
        self.connects
    }

    pub fn is_noop(&self) -> bool {
        !self.connects
    }
}

fn selected_is_connected(snapshot: &ConnectionSnapshot, selected: &BackendIdentity) -> bool {
    snapshot.connected().contains(selected)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SwitchOutcome {
    Applied {
        completed: Vec<CommandResult>,
        final_snapshot: ConnectionSnapshot,
    },
    Disagreed {
        completed: Vec<CommandResult>,
        final_snapshot: ConnectionSnapshot,
    },
    StaleDiscovery {
        final_snapshot: ConnectionSnapshot,
    },
    Noop {
        final_snapshot: ConnectionSnapshot,
    },
    /// the runtime was still changing Myna or a model the switch touches, so
    /// nothing ran: it would refuse the connect after the disconnect had
    /// gone through. Carries the change's summary, in the runtime's English.
    Busy {
        change: String,
        final_snapshot: ConnectionSnapshot,
    },
    Failed {
        completed: Vec<CommandResult>,
        error: SystemConfiguratorError,
        final_snapshot: Option<ConnectionSnapshot>,
        discovery_error: Option<BackendSurfaceError>,
    },
    Cancelled {
        completed: Vec<CommandResult>,
        final_snapshot: Option<ConnectionSnapshot>,
        discovery_error: Option<BackendSurfaceError>,
    },
    FinalDiscoveryFailed {
        completed: Vec<CommandResult>,
        error: BackendSurfaceError,
    },
}

/// What a finished switch tells the user; the radio shows the rest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SwitchNotice {
    None,
    /// The model asked for is not the one connected.
    Failed,
    /// The commands ran, but the connections could not be read back.
    Unconfirmed,
}

impl SwitchOutcome {
    pub fn notice(&self) -> SwitchNotice {
        match self {
            Self::Applied { .. } | Self::Noop { .. } | Self::Cancelled { .. } => SwitchNotice::None,
            Self::Failed { .. }
            | Self::Busy { .. }
            | Self::Disagreed { .. }
            | Self::StaleDiscovery { .. } => SwitchNotice::Failed,
            Self::FinalDiscoveryFailed { .. } => SwitchNotice::Unconfirmed,
        }
    }

    pub fn final_snapshot(&self) -> Option<&ConnectionSnapshot> {
        match self {
            Self::Applied { final_snapshot, .. }
            | Self::Disagreed { final_snapshot, .. }
            | Self::StaleDiscovery { final_snapshot }
            | Self::Busy { final_snapshot, .. }
            | Self::Noop { final_snapshot } => Some(final_snapshot),
            Self::Failed { final_snapshot, .. } | Self::Cancelled { final_snapshot, .. } => {
                final_snapshot.as_ref()
            }
            Self::FinalDiscoveryFailed { .. } => None,
        }
    }
}

pub async fn execute_switch(
    plan: &SwitchPlan,
    runtime: &dyn PackageRuntime,
    repository: &dyn BackendRepository,
    cancellation: CancellationToken,
) -> SwitchOutcome {
    let preflight = match repository.refresh(CancellationToken::new()).await {
        Ok(snapshot) => snapshot,
        Err(error) => {
            return SwitchOutcome::FinalDiscoveryFailed {
                completed: Vec::new(),
                error,
            };
        }
    };

    // The connections moved since the plan was made: plan again from what
    // was just read, once, so a mismatch cannot repeat on every attempt.
    let replanned;
    let plan = if preflight.same_wiring(plan.baseline()) {
        plan
    } else {
        match SwitchPlan::new(&preflight, plan.selected().clone()) {
            Ok(fresh) => {
                replanned = fresh;
                &replanned
            }
            Err(_) => {
                return SwitchOutcome::StaleDiscovery {
                    final_snapshot: preflight,
                };
            }
        }
    };
    if plan.is_noop() {
        return SwitchOutcome::Noop {
            final_snapshot: preflight,
        };
    }
    if cancellation.is_cancelled() {
        return settle_after_refresh(Vec::new(), SystemConfiguratorError::Cancelled, repository)
            .await;
    }
    if let Some(change) = change_holding(plan, runtime).await {
        return SwitchOutcome::Busy {
            change,
            final_snapshot: preflight,
        };
    }

    let execution = runtime.switch_connection(plan, cancellation.clone()).await;
    match execution {
        Ok(completed) => match repository.refresh(CancellationToken::new()).await {
            Ok(final_snapshot) if selected_is_connected(&final_snapshot, plan.selected()) => {
                SwitchOutcome::Applied {
                    completed,
                    final_snapshot,
                }
            }
            Ok(final_snapshot) => SwitchOutcome::Disagreed {
                completed,
                final_snapshot,
            },
            Err(error) => SwitchOutcome::FinalDiscoveryFailed { completed, error },
        },
        Err(failure) => {
            let (completed, error) = failure.into_parts();
            settle_after_refresh(completed, error, repository).await
        }
    }
}

/// The summary of a the runtime change in progress on Myna or a provider the switch
/// touches: the runtime would refuse the connect. Changes that cannot be read
/// hold nothing; the connect's own refusal is then the report.
async fn change_holding(plan: &SwitchPlan, runtime: &dyn PackageRuntime) -> Option<String> {
    let baseline = plan.baseline();
    let providers: Vec<&str> = [
        crate::onboarding::CLIENT_COMPONENT,
        plan.selected().provider(),
    ]
    .into_iter()
    .chain(
        baseline
            .connected()
            .iter()
            .chain(baseline.strays())
            .map(BackendIdentity::provider),
    )
    .collect();
    let changes = runtime
        .activity_in_progress(CancellationToken::new())
        .await
        .ok()?;
    changes
        .iter()
        .find(|change| change.concerns(&providers))
        .map(|change| change.summary().to_owned())
}

/// How setting up waits for the runtime to finish a change to Myna or a backend:
/// how often it looks, for how long, what it sleeps on in between, and what
/// stops it.
pub struct ActivityWait<'a> {
    pub interval: Duration,
    pub timeout: Duration,
    pub sleep: &'a dyn Fn(Duration) -> Pin<Box<dyn Future<Output = ()>>>,
    pub cancellation: CancellationToken,
}

impl std::fmt::Debug for ActivityWait<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ActivityWait").finish_non_exhaustive()
    }
}

/// What setting up is doing, as it starts doing it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SetupStage {
    /// Reading the connections and what the runtime is still doing.
    Checking,
    /// the runtime is still changing Myna or a model, as its next read shows.
    Waiting(ApplyProgress),
    /// Connecting this backend provider to Myna, then restarting Myna.
    Connecting(String),
    /// Restarting Myna against the backend already connected.
    Restarting,
}

/// Why setting up did not leave dictation running.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SetupError {
    /// The user dismissed the connection's polkit prompt, or the wizard
    /// stopped the setup: nothing to report.
    Cancelled,
    /// What went wrong, for the report.
    Failed(String),
    /// the runtime was still working on one of the providers when the wait ran out;
    /// carries its change summary, in the runtime's English, for the details.
    Busy(String),
    /// A step that failed as the runtime or systemctl reported it, whose report
    /// names that step.
    Step(SystemConfiguratorError),
}

impl std::fmt::Display for SetupError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Cancelled => {
                formatter.write_str(&gettextrs::gettext("The change was cancelled."))
            }
            Self::Failed(message) => formatter.write_str(message),
            Self::Busy(change) => write!(formatter, "still busy with \"{change}\""),
            Self::Step(error) => write!(formatter, "{error}"),
        }
    }
}

impl From<String> for SetupError {
    fn from(message: String) -> Self {
        Self::Failed(message)
    }
}

/// How setting up left the daemon.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Settled {
    /// Restarted, so the caller waits for it to come back.
    Restarted,
    /// Left running as it was.
    LeftRunning,
}

/// Leave dictation running on a backend. With none connected, connect
/// `preferred`, or the first discovered backend without it or with none; the
/// connect restarts Myna. With any connected, only restart, because the
/// daemon may have started before the backend was installed. `report` hears each
/// stage as it starts; a wait cancelled before it ends changes nothing.
pub async fn ensure_backend_active(
    repository: &dyn BackendRepository,
    runtime: &dyn PackageRuntime,
    preferred: Option<&str>,
    wait: &ActivityWait<'_>,
    report: &dyn Fn(SetupStage),
) -> Result<Settled, SetupError> {
    report(SetupStage::Checking);
    let mut snapshot = repository
        .refresh(CancellationToken::new())
        .await
        .map_err(|error| error.message().to_owned())?;
    let providers = std::iter::once(crate::onboarding::CLIENT_COMPONENT.to_owned())
        .chain(
            snapshot
                .backends()
                .iter()
                .map(|backend| backend.provider().to_owned()),
        )
        .collect::<Vec<_>>();
    if wait_for_activity(runtime, &providers, wait, report).await? {
        report(SetupStage::Checking);
        snapshot = repository
            .refresh(CancellationToken::new())
            .await
            .map_err(|error| error.message().to_owned())?;
    }
    if !snapshot.connected().is_empty() {
        report(SetupStage::Restarting);
        return runtime
            .restart_daemon(CancellationToken::new())
            .await
            .map(|()| Settled::Restarted)
            .map_err(|error| {
                if matches!(error, SystemConfiguratorError::Cancelled) {
                    SetupError::Cancelled
                } else {
                    SetupError::Step(error)
                }
            });
    }
    let backends = snapshot.backends();
    let Some(selected) = backends
        .iter()
        .find(|backend| Some(backend.provider()) == preferred)
        .or_else(|| backends.first())
        .cloned()
    else {
        return Err(SetupError::Failed(gettextrs::gettext(
            "No model is connected.",
        )));
    };
    let plan = SwitchPlan::new(&snapshot, selected.clone()).map_err(|err| {
        gio::glib::g_warning!(crate::LOG_DOMAIN, "switch plan rejected: {err:?}");
        SetupError::Failed(gettextrs::gettext(
            "The model is not available to switch to.",
        ))
    })?;
    report(SetupStage::Connecting(selected.provider().to_owned()));
    match execute_switch(&plan, runtime, repository, CancellationToken::new()).await {
        SwitchOutcome::Applied { .. } => Ok(Settled::Restarted),
        SwitchOutcome::Noop { .. } => Ok(Settled::LeftRunning),
        SwitchOutcome::Failed { error, .. } => Err(SetupError::Step(error)),
        SwitchOutcome::FinalDiscoveryFailed { error, .. } => {
            Err(SetupError::Failed(error.message().to_owned()))
        }
        SwitchOutcome::Cancelled { .. } => Err(SetupError::Cancelled),
        SwitchOutcome::Busy { change, .. } => Err(SetupError::Busy(change)),
        SwitchOutcome::Disagreed { .. } | SwitchOutcome::StaleDiscovery { .. } => {
            Err(SetupError::Failed(gettextrs::gettext(
                "The model changed while it was being switched on. Try again.",
            )))
        }
    }
}

/// Wait until the runtime has no change in progress on one of `providers`, and say
/// whether there was one.
async fn wait_for_activity(
    runtime: &dyn PackageRuntime,
    providers: &[String],
    wait: &ActivityWait<'_>,
    report: &dyn Fn(SetupStage),
) -> Result<bool, SetupError> {
    let mut waited = Duration::ZERO;
    loop {
        if wait.cancellation.is_cancelled() {
            return Err(SetupError::Cancelled);
        }
        let changes = runtime
            .activity_in_progress(wait.cancellation.clone())
            .await?;
        let Some(change) = changes.iter().find(|change| change.concerns(providers)) else {
            return Ok(waited > Duration::ZERO);
        };
        if waited >= wait.timeout {
            return Err(SetupError::Busy(change.summary().to_owned()));
        }
        report(SetupStage::Waiting(change.progress()));
        (wait.sleep)(wait.interval).await;
        waited += wait.interval;
    }
}

async fn settle_after_refresh(
    completed: Vec<CommandResult>,
    error: SystemConfiguratorError,
    repository: &dyn BackendRepository,
) -> SwitchOutcome {
    let (final_snapshot, discovery_error) = match repository.refresh(CancellationToken::new()).await
    {
        Ok(snapshot) => (Some(snapshot), None),
        Err(error) => (None, Some(error)),
    };
    if matches!(error, SystemConfiguratorError::Cancelled) {
        SwitchOutcome::Cancelled {
            completed,
            final_snapshot,
            discovery_error,
        }
    } else {
        SwitchOutcome::Failed {
            completed,
            error,
            final_snapshot,
            discovery_error,
        }
    }
}

#[derive(Clone, Debug)]
pub struct SwitchRequest {
    operation_token: u64,
    plan: SwitchPlan,
    cancellation: CancellationToken,
}

impl SwitchRequest {
    pub fn operation_token(&self) -> u64 {
        self.operation_token
    }

    pub fn plan(&self) -> &SwitchPlan {
        &self.plan
    }

    pub fn cancellation(&self) -> CancellationToken {
        self.cancellation.clone()
    }
}

pub struct ActiveBackendController {
    inner: RefCell<ControllerState>,
    coordinator: OperationCoordinator,
}

impl std::fmt::Debug for ActiveBackendController {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ActiveBackendController")
            .finish_non_exhaustive()
    }
}

struct ControllerState {
    snapshot: ConnectionSnapshot,
    verified: bool,
    generation: u64,
    pending: Option<PendingSwitch>,
}

struct PendingSwitch {
    token: u64,
    selected: BackendIdentity,
}

impl ActiveBackendController {
    pub fn with_coordinator(
        snapshot: ConnectionSnapshot,
        coordinator: OperationCoordinator,
    ) -> Self {
        Self {
            inner: RefCell::new(ControllerState {
                snapshot,
                verified: true,
                generation: 0,
                pending: None,
            }),
            coordinator,
        }
    }

    pub fn snapshot(&self) -> ConnectionSnapshot {
        self.inner.borrow().snapshot.clone()
    }

    pub fn set_snapshot(&self, snapshot: ConnectionSnapshot) -> bool {
        let mut inner = self.inner.borrow_mut();
        if inner.pending.is_some() {
            return false;
        }
        inner.snapshot = snapshot;
        inner.verified = true;
        true
    }

    /// The backend the list marks: a pending switch's target, else the one
    /// connected backend.
    pub fn chosen(&self) -> Option<BackendIdentity> {
        let inner = self.inner.borrow();
        if let Some(pending) = &inner.pending {
            return Some(pending.selected.clone());
        }
        match inner.snapshot.active_state() {
            ActiveBackendState::Connected(active) => Some(active),
            ActiveBackendState::Disconnected | ActiveBackendState::MultiplyConnected(_) => None,
        }
    }

    pub fn begin(&self, selected: BackendIdentity) -> Result<SwitchRequest, PrepareSwitchError> {
        let mut inner = self.inner.borrow_mut();
        if inner.pending.is_some() {
            return Err(PrepareSwitchError::Busy);
        }
        let plan = SwitchPlan::new(&inner.snapshot, selected.clone())?;
        let operation = self
            .coordinator
            .begin(OperationKind::BackendSwitch)
            .ok()
            .ok_or(PrepareSwitchError::Busy)?;
        let operation_token = operation.token();
        let cancellation = operation.cancellation();
        inner.generation = operation_token;
        inner.pending = Some(PendingSwitch {
            token: operation_token,
            selected,
        });
        Ok(SwitchRequest {
            operation_token,
            plan,
            cancellation,
        })
    }

    /// Stop waiting on the pending switch (a prompt nobody answers holds it
    /// for minutes): the switch ends as cancelled and the list is live again.
    pub fn cancel_pending(&self) -> bool {
        let inner = self.inner.borrow();
        inner
            .pending
            .as_ref()
            .is_some_and(|pending| self.coordinator.cancel(pending.token))
    }

    pub fn abandon(&self) {
        let mut inner = self.inner.borrow_mut();
        if let Some(pending) = inner.pending.take() {
            self.coordinator.abandon(pending.token);
        }
    }

    #[expect(
        clippy::needless_pass_by_value,
        reason = "public controller API takes SwitchOutcome by value"
    )]
    pub fn complete(&self, operation_token: u64, outcome: SwitchOutcome) -> bool {
        let mut inner = self.inner.borrow_mut();
        if inner
            .pending
            .as_ref()
            .is_none_or(|pending| pending.token != operation_token)
        {
            return false;
        }
        inner.pending = None;
        self.coordinator.complete(operation_token);
        if let Some(snapshot) = outcome.final_snapshot() {
            inner.snapshot = snapshot.clone();
            inner.verified = true;
        } else {
            inner.verified = false;
        }
        true
    }

    pub fn switching_to(&self) -> Option<BackendIdentity> {
        let inner = self.inner.borrow();
        inner
            .pending
            .as_ref()
            .map(|pending| pending.selected.clone())
    }

    pub fn verified(&self) -> bool {
        self.inner.borrow().verified
    }
}
