use std::time::Duration;

use crate::backend_controller::BackendPage;
use crate::command::CancellationToken;
use crate::domain::{
    BackendIdentity, BackendSnapshot, BackendSurface, CommandResult, ConfigValue, ServiceState,
    StagedChange,
};
use crate::ports::{BackendRepository, FailedStep, SystemConfiguratorError};
use crate::runtime::PackageRuntime;

const READINESS_ATTEMPTS: usize = 30;
/// How long an apply waits for the runtime to finish a change to the backend.
const ACTIVITY_ATTEMPTS: usize = 15 * 60;
#[cfg(not(test))]
const READINESS_RETRY_DELAY: Duration = Duration::from_secs(1);
#[cfg(test)]
const READINESS_RETRY_DELAY: Duration = Duration::ZERO;

#[cfg(not(test))]
const ACTIVITY_RETRY_DELAY: Duration = Duration::from_secs(1);
#[cfg(test)]
const ACTIVITY_RETRY_DELAY: Duration = Duration::ZERO;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ValidationIssue {
    title: String,
    message: String,
}

impl ValidationIssue {
    pub fn new(title: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            message: message.into(),
        }
    }

    pub fn title(&self) -> &str {
        &self.title
    }

    pub fn message(&self) -> &str {
        &self.message
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PrepareApplyError {
    NoChanges,
    Invalid(Vec<ValidationIssue>),
}

/// The backend's engine as a change asks for it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EngineChoice {
    /// Whichever engine the machine can run.
    Auto,
    Named(String),
}

/// What an apply asks of a backend, with no word of how a runtime does it:
/// these settings written, this model and engine selected, the backend
/// restarted to take them.
#[derive(Clone, Debug, PartialEq)]
pub struct ApplyPreview {
    backend: BackendIdentity,
    changes: Vec<StagedChange>,
    assignments: Vec<(String, ConfigValue)>,
    model: Option<String>,
    engine: Option<EngineChoice>,
}

impl ApplyPreview {
    pub fn new(
        backend: BackendIdentity,
        changes: Vec<StagedChange>,
    ) -> Result<Self, PrepareApplyError> {
        if changes.is_empty() {
            return Err(PrepareApplyError::NoChanges);
        }

        let mut changes = changes;
        changes.sort_by(|left, right| left.key().cmp(right.key()));

        let mut issues = validate_backend_identity(&backend);
        let mut assignments: Vec<(String, ConfigValue)> = Vec::new();
        let mut model = None;
        let mut engine = None;
        for change in &changes {
            match change.key() {
                "model" | "engine" => match change.proposed() {
                    ConfigValue::Text(value) => {
                        if change.key() == "model" {
                            model = Some(value.clone());
                        } else {
                            engine = Some(value.clone());
                        }
                    }
                    ConfigValue::Null
                    | ConfigValue::Boolean(_)
                    | ConfigValue::Integer(_)
                    | ConfigValue::Number(_) => issues.push(ValidationIssue::new(
                        change.key(),
                        gettextrs::gettext("selector value must be text"),
                    )),
                },
                _ => match validate_value(change.proposed()) {
                    Ok(()) => {
                        assignments.push((change.key().to_owned(), change.proposed().clone()));
                    }
                    Err(message) => issues.push(ValidationIssue::new(change.key(), message)),
                },
            }
        }
        if backend
            .config_handle()
            .is_none_or(|handle| handle.trim().is_empty())
        {
            for change in &changes {
                issues.push(ValidationIssue::new(
                    change.key(),
                    gettextrs::gettext("the model's settings command could not be found"),
                ));
            }
        }
        if !issues.is_empty() {
            return Err(PrepareApplyError::Invalid(issues));
        }

        let engine = engine.map(|engine| {
            if engine == "auto" {
                EngineChoice::Auto
            } else {
                EngineChoice::Named(engine)
            }
        });
        Ok(Self {
            backend,
            changes,
            assignments,
            model,
            engine,
        })
    }

    pub fn backend(&self) -> &BackendIdentity {
        &self.backend
    }

    pub fn changes(&self) -> &[StagedChange] {
        &self.changes
    }

    /// The settings to write, in key order.
    pub fn assignments(&self) -> &[(String, ConfigValue)] {
        &self.assignments
    }

    /// The model to select, when the apply names one.
    pub fn model(&self) -> Option<&str> {
        self.model.as_deref()
    }

    /// The engine to select, when the apply names one.
    pub fn engine(&self) -> Option<&EngineChoice> {
        self.engine.as_ref()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ReadBackMismatch {
    key: String,
    requested: ConfigValue,
    actual: Option<ConfigValue>,
}

impl ReadBackMismatch {
    pub fn key(&self) -> &str {
        &self.key
    }

    pub fn requested(&self) -> &ConfigValue {
        &self.requested
    }

    pub fn actual(&self) -> Option<&ConfigValue> {
        self.actual.as_ref()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrivilegedFailure {
    step: FailedStep,
    message: String,
}

impl PrivilegedFailure {
    pub fn step(&self) -> &FailedStep {
        &self.step
    }

    pub fn message(&self) -> &str {
        &self.message
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum ApplyFailure {
    CancelledExecution,
    /// The runtime was still changing the backend when the wait ran out;
    /// carries its summary, in the runtime's English.
    Busy {
        summary: String,
    },
    VerificationCancelled {
        commands: Vec<CommandResult>,
        snapshot: Box<BackendSnapshot>,
    },
    AuthorizationDenied {
        details: PrivilegedFailure,
    },
    ValuesRejected {
        details: PrivilegedFailure,
    },
    Execution {
        details: PrivilegedFailure,
    },
    PartialExecution {
        snapshot: Box<BackendSnapshot>,
        commands: Vec<CommandResult>,
        failure: Box<SystemConfiguratorError>,
    },
    RestartReadiness {
        snapshot: Box<BackendSnapshot>,
        message: String,
    },
    ReadBackUnavailable {
        snapshot: Box<BackendSnapshot>,
        errors: Vec<crate::domain::BackendSurfaceError>,
    },
    ReadBackMismatch {
        snapshot: Box<BackendSnapshot>,
        mismatches: Vec<ReadBackMismatch>,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct ApplySuccess {
    snapshot: BackendSnapshot,
}

impl ApplySuccess {
    pub fn snapshot(&self) -> &BackendSnapshot {
        &self.snapshot
    }
}

/// The plan for the one change the user just made on Model Settings: `key`
/// becomes `value`, replacing what the page last read.
pub fn prepare_change(
    page: &BackendPage,
    key: &str,
    value: ConfigValue,
) -> Result<ApplyPreview, PrepareApplyError> {
    let Some(row) = page.rows().iter().find(|row| row.key() == key) else {
        return Err(PrepareApplyError::NoChanges);
    };
    if row.value() == &value {
        return Err(PrepareApplyError::NoChanges);
    }
    let metadata = row.metadata();
    let invalid = |message: String| {
        PrepareApplyError::Invalid(vec![ValidationIssue::new(metadata.title(), message)])
    };
    metadata.validation().validate(&value).map_err(invalid)?;
    let change = StagedChange::new(key, row.value().clone(), value)
        .map_err(|error| invalid(error.message().to_owned()))?;
    let identity = page.snapshot().map_or_else(
        || page.identity().clone(),
        |snapshot| snapshot.identity().clone(),
    );
    ApplyPreview::new(identity, vec![change])
}

pub async fn execute_backend_apply(
    preview: &ApplyPreview,
    runtime: &dyn PackageRuntime,
    repository: &dyn BackendRepository,
    cancellation: CancellationToken,
) -> Result<ApplySuccess, ApplyFailure> {
    wait_for_activity(preview, runtime, &cancellation).await?;
    let commands = match runtime
        .configure_backend(preview, cancellation.clone())
        .await
    {
        Ok(commands) => commands,
        Err(failure) => {
            let (commands, error) = failure.into_parts();
            if commands.is_empty() {
                return Err(map_system_error(error));
            }
            let snapshot = repository
                .read_snapshot(preview.backend(), CancellationToken::new())
                .await;
            return Err(ApplyFailure::PartialExecution {
                snapshot: Box::new(snapshot),
                commands,
                failure: Box::new(error),
            });
        }
    };
    if cancellation.is_cancelled() {
        let snapshot = repository
            .read_snapshot(preview.backend(), CancellationToken::new())
            .await;
        return Err(ApplyFailure::PartialExecution {
            snapshot: Box::new(snapshot),
            commands,
            failure: Box::new(SystemConfiguratorError::Cancelled),
        });
    }

    let mut attempt = 0;
    let verification = CancellationToken::new();
    let snapshot = loop {
        let snapshot = repository
            .read_snapshot(preview.backend(), verification.clone())
            .await;

        if verification.is_cancelled() {
            return Err(ApplyFailure::VerificationCancelled {
                commands,
                snapshot: Box::new(snapshot),
            });
        }
        if cancellation.is_cancelled() {
            return Err(ApplyFailure::PartialExecution {
                snapshot: Box::new(snapshot),
                commands,
                failure: Box::new(SystemConfiguratorError::Cancelled),
            });
        }

        if let Some(message) = readiness_failure(&snapshot) {
            attempt += 1;
            if attempt >= READINESS_ATTEMPTS || readiness_failure_is_terminal(&snapshot) {
                return Err(ApplyFailure::RestartReadiness {
                    snapshot: Box::new(snapshot),
                    message,
                });
            }
        } else {
            let read_errors = read_back_errors(preview, &snapshot);
            if read_errors.is_empty() {
                break snapshot;
            }
            attempt += 1;
            if attempt >= READINESS_ATTEMPTS {
                return Err(ApplyFailure::ReadBackUnavailable {
                    snapshot: Box::new(snapshot),
                    errors: read_errors,
                });
            }
        }
        gio::glib::timeout_future(READINESS_RETRY_DELAY).await;
    };

    let mismatches = read_back_mismatches(preview, &snapshot);
    if !mismatches.is_empty() {
        return Err(ApplyFailure::ReadBackMismatch {
            snapshot: Box::new(snapshot),
            mismatches,
        });
    }

    Ok(ApplySuccess { snapshot })
}

/// A refresh of the backend restarts it and holds the runtime's lock, so a
/// setting applied meanwhile would fail: wait for it to finish. The row
/// already shows what the runtime is doing.
async fn wait_for_activity(
    preview: &ApplyPreview,
    runtime: &dyn PackageRuntime,
    cancellation: &CancellationToken,
) -> Result<(), ApplyFailure> {
    let providers = [preview.backend().provider().to_owned()];
    let mut running = None;
    for _ in 0..=ACTIVITY_ATTEMPTS {
        running = match runtime.activity_in_progress(cancellation.clone()).await {
            Ok(changes) => changes
                .into_iter()
                .find(|change| change.concerns(&providers)),
            Err(_) => None,
        };
        if running.is_none() {
            return Ok(());
        }
        if cancellation.is_cancelled() {
            return Err(ApplyFailure::CancelledExecution);
        }
        gio::glib::timeout_future(ACTIVITY_RETRY_DELAY).await;
    }
    Err(ApplyFailure::Busy {
        summary: running
            .map(|change| change.summary().to_owned())
            .unwrap_or_default(),
    })
}

fn validate_backend_identity(backend: &BackendIdentity) -> Vec<ValidationIssue> {
    if backend.provider().trim().is_empty() {
        vec![ValidationIssue::new(
            gettextrs::gettext("Model"),
            gettextrs::gettext("the model's restart command could not be built"),
        )]
    } else {
        Vec::new()
    }
}

fn read_back_errors(
    preview: &ApplyPreview,
    snapshot: &BackendSnapshot,
) -> Vec<crate::domain::BackendSurfaceError> {
    let mut surfaces = Vec::new();
    for change in preview.changes() {
        let surface = match change.key() {
            "model" => BackendSurface::Models,
            "engine" => BackendSurface::Engines,
            _ => BackendSurface::ModelctlConfig,
        };
        if !surfaces.contains(&surface) {
            surfaces.push(surface);
        }
    }
    surfaces
        .into_iter()
        .filter_map(|surface| snapshot.error(surface).cloned())
        .collect()
}

pub fn read_back_mismatches(
    preview: &ApplyPreview,
    snapshot: &BackendSnapshot,
) -> Vec<ReadBackMismatch> {
    preview
        .changes()
        .iter()
        .filter_map(|change| {
            let actual = snapshot.value(change.key());
            let confirmed = actual.as_ref() == Some(change.proposed())
                || auto_engine_resolved(change, snapshot);
            if confirmed {
                None
            } else {
                Some(ReadBackMismatch {
                    key: change.key().to_owned(),
                    requested: change.proposed().clone(),
                    actual,
                })
            }
        })
        .collect()
}

fn auto_engine_resolved(change: &StagedChange, snapshot: &BackendSnapshot) -> bool {
    if change.key() != "engine" || change.proposed() != &ConfigValue::Text("auto".to_owned()) {
        return false;
    }
    let Some(engines) = snapshot.engines() else {
        return false;
    };
    let Some(active) = engines.active() else {
        return false;
    };
    engines
        .options()
        .iter()
        .any(|engine| engine.name() == active && engine.compatible())
}

/// A setting the backend could take: a number must be finite.
fn validate_value(value: &ConfigValue) -> Result<(), String> {
    match value {
        ConfigValue::Number(number) if !number.is_finite() => {
            Err(gettextrs::gettext("value must be a finite number"))
        }
        ConfigValue::Null
        | ConfigValue::Boolean(_)
        | ConfigValue::Integer(_)
        | ConfigValue::Number(_)
        | ConfigValue::Text(_) => Ok(()),
    }
}

fn map_system_error(error: SystemConfiguratorError) -> ApplyFailure {
    match error {
        SystemConfiguratorError::Cancelled => ApplyFailure::CancelledExecution,
        SystemConfiguratorError::AuthorizationDenied { step, message } => {
            ApplyFailure::AuthorizationDenied {
                details: PrivilegedFailure { step, message },
            }
        }
        SystemConfiguratorError::ValuesRejected { step, message } => ApplyFailure::ValuesRejected {
            details: PrivilegedFailure { step, message },
        },
        SystemConfiguratorError::Execution { step, message } => ApplyFailure::Execution {
            details: PrivilegedFailure { step, message },
        },
    }
}

/// Why the restart is not confirmed, for the report's details: a sentence,
/// then the raw reason on the next line when there is one.
fn readiness_failure(snapshot: &BackendSnapshot) -> Option<String> {
    let unconfirmed = || gettextrs::gettext("The model's restart could not be confirmed.");

    if let Some(error) = snapshot.error(BackendSurface::Status) {
        return Some(format!("{}\n{}", unconfirmed(), error.message()));
    }

    if let Some(status) = snapshot.status() {
        if status.services().is_empty() {
            return Some(format!("{}\nno service health was reported", unconfirmed()));
        }
        let failing: Vec<String> = status
            .services()
            .iter()
            .filter(|service| !service.is_active())
            .map(|service| {
                format!(
                    "{} ({})",
                    service.name(),
                    service_state_label(service.state())
                )
            })
            .collect();
        if !failing.is_empty() {
            return Some(format!(
                "{}\n{}",
                gettextrs::gettext("The model did not restart."),
                failing.join(", ")
            ));
        }
    } else {
        return Some(unconfirmed());
    }

    None
}

fn readiness_failure_is_terminal(snapshot: &BackendSnapshot) -> bool {
    snapshot.status().is_some_and(|status| {
        status
            .services()
            .iter()
            .any(|service| matches!(service.state(), ServiceState::Failed))
    })
}

fn service_state_label(state: &ServiceState) -> String {
    match state {
        ServiceState::Active => gettextrs::pgettext("service state", "active"),
        ServiceState::Inactive => gettextrs::pgettext("service state", "inactive"),
        ServiceState::Failed => gettextrs::pgettext("service state", "failed"),
        ServiceState::Unknown(_) => gettextrs::pgettext("service state", "unknown"),
    }
}

#[cfg(test)]
mod snap_tests;
