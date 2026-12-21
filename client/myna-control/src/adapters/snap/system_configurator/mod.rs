mod errors;
mod switch_plan;
#[cfg(test)]
mod tests;

use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;

use myna_core::speech_models::ModelFamily;

use crate::active_backend::SwitchPlan;
use crate::adapters::snap::apply_plan::PlanKind;
use crate::adapters::snap::install::{INSTALL_FLAG, abort_request, install_request};
use crate::adapters::snap::modelctl::apply_requests;
use crate::adapters::snap::snapd_client::{INTERFACES, SnapdClient, UnixSocketSnapdClient};
use crate::backend_apply::ApplyPreview;
use crate::command::{CancellationToken, CommandRequest, CommandRunner};
use crate::domain::CommandResult;
use crate::downloads::StoreSizes;
use crate::onboarding::MYNA_SNAP;
use crate::ports::{SystemConfiguratorError, SystemConfiguratorFailure};
use crate::runtime::{
    PackageRuntime, Prerequisite, PrerequisiteState, RuntimeCapabilities, RuntimeKind, SetUpPlan,
};
use crate::snap_changes::ChangeInProgress;

pub use self::errors::snapd_error_to_system_error;
use self::errors::{execute_plan, map_command_error};
pub use self::switch_plan::{MYNA_USER_UNIT, myna_restart_request, switch_requests};
use self::switch_plan::{SwitchStep, validate_switch_plan};

#[cfg(test)]
use crate::adapters::snap::snapd_client::SnapdError;

/// Adapter that:
///
/// * executes backend switch interface operations directly against the host
///   snapd REST API over `/run/snapd.socket` (no `pkexec`, no shell), running
///   blocking socket I/O off the GTK main loop, then restarts Myna's user
///   service through `systemctl --user`, and
/// * runs a backend setting `apply` as one `pkexec` invocation of this same
///   binary in [`crate::adapters::snap::apply_plan`] executor mode, so the user authorizes
///   once per apply rather than once per command.
pub struct SnapRuntime {
    runner: Arc<dyn CommandRunner>,
    snapd: Arc<dyn SnapdClient>,
    executor: PathBuf,
}

impl std::fmt::Debug for SnapRuntime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SnapRuntime").finish_non_exhaustive()
    }
}

impl SnapRuntime {
    pub fn new(runner: Arc<dyn CommandRunner>) -> Self {
        Self::with_snapd_client(runner, Arc::new(UnixSocketSnapdClient::new()))
    }

    /// Construct with a custom snapd client. Used by tests to point the adapter at a fake Unix socket server.
    pub fn with_snapd_client(runner: Arc<dyn CommandRunner>, snapd: Arc<dyn SnapdClient>) -> Self {
        Self {
            runner,
            snapd,
            executor: default_executor(),
        }
    }

    /// Override the binary `pkexec` runs in executor mode.
    #[must_use]
    pub fn with_executor(mut self, executor: impl Into<PathBuf>) -> Self {
        self.executor = executor.into();
        self
    }
}

/// The executor is this binary. `pkexec` needs an absolute path and resolves
/// nothing through `$PATH` of the caller.
fn default_executor() -> PathBuf {
    std::env::current_exe().unwrap_or_else(|_| PathBuf::from("myna-config"))
}

#[async_trait(?Send)]
impl PackageRuntime for SnapRuntime {
    fn kind(&self) -> RuntimeKind {
        RuntimeKind::Snap
    }

    fn capabilities(&self) -> RuntimeCapabilities {
        RuntimeCapabilities::ALL
    }

    async fn download_sizes(&self) -> Result<StoreSizes, String> {
        let models = ModelFamily::all().iter().map(|family| family.snap_name());
        let snaps: Vec<&str> = [MYNA_SNAP].into_iter().chain(models).collect();
        crate::adapters::snap::store_sizes::sizes(&snaps).await
    }

    async fn switch_connection(
        &self,
        plan: &SwitchPlan,
        cancellation: CancellationToken,
    ) -> Result<Vec<CommandResult>, SystemConfiguratorFailure> {
        let actions = validate_switch_plan(plan)?;
        let mut completed: Vec<CommandResult> = Vec::with_capacity(actions.len());
        for step in actions {
            if cancellation.is_cancelled() {
                return Err(SystemConfiguratorFailure::new(
                    completed,
                    SystemConfiguratorError::Cancelled,
                ));
            }
            let request = match &step {
                SwitchStep::Interface { request, .. } | SwitchStep::Restart { request } => {
                    request.clone()
                }
            };
            let outcome = match step {
                SwitchStep::Interface { action, .. } => self
                    .snapd
                    .apply_interface_action(action, cancellation.clone())
                    .await
                    .map(|_| ())
                    .map_err(|error| {
                        snapd_error_to_system_error(interface_request(&request), error)
                    }),
                SwitchStep::Restart { .. } => self.restart_daemon(cancellation.clone()).await,
            };
            match outcome {
                Ok(()) => {
                    completed.push(CommandResult::new(
                        request.executable().to_owned(),
                        request.arguments().to_vec(),
                        Some(0),
                        String::new(),
                        String::new(),
                    ));
                }
                Err(error) => {
                    return Err(SystemConfiguratorFailure::new(completed, error));
                }
            }
        }
        Ok(completed)
    }

    async fn restart_daemon(
        &self,
        cancellation: CancellationToken,
    ) -> Result<(), SystemConfiguratorError> {
        let request = myna_restart_request();
        self.runner
            .run(request.clone(), cancellation)
            .await
            .map(|_| ())
            .map_err(|error| map_command_error(request.executable(), request.arguments(), error))
    }

    async fn configure_backend(
        &self,
        preview: &ApplyPreview,
        cancellation: CancellationToken,
    ) -> Result<Vec<CommandResult>, SystemConfiguratorFailure> {
        let requests = apply_requests(preview);
        let commands = execute_plan(
            self.runner.as_ref(),
            &self.executor,
            PlanKind::Apply,
            &requests,
            cancellation,
        )
        .await?;
        let ran_every_operation = commands.len() == requests.len()
            && commands.iter().zip(&requests).all(|(result, request)| {
                result.executable() == request.executable()
                    && result.arguments() == request.arguments()
                    && result.exit_status() == Some(0)
            });
        if ran_every_operation {
            Ok(commands)
        } else {
            Err(SystemConfiguratorFailure::new(
                commands,
                SystemConfiguratorError::execution(
                    "pkexec",
                    Vec::new(),
                    None,
                    "",
                    "the privileged apply plan did not execute every operation",
                ),
            ))
        }
    }

    async fn activity_in_progress(
        &self,
        cancellation: CancellationToken,
    ) -> Result<Vec<ChangeInProgress>, String> {
        self.snapd
            .changes_in_progress(cancellation)
            .await
            .map_err(|error| error.to_string())
    }

    async fn finished_activity(
        &self,
        cancellation: CancellationToken,
    ) -> Result<Vec<ChangeInProgress>, String> {
        self.snapd
            .all_changes(cancellation)
            .await
            .map_err(|error| error.to_string())
    }

    async fn abort_activity(
        &self,
        change_id: &str,
        cancellation: CancellationToken,
    ) -> Result<(), SystemConfiguratorError> {
        self.snapd
            .abort_change(change_id, cancellation)
            .await
            .map_err(|error| snapd_error_to_system_error(abort_request(change_id), error))
    }

    async fn prerequisites(
        &self,
        cancellation: CancellationToken,
    ) -> Result<Vec<PrerequisiteState>, String> {
        let met = self
            .snapd
            .user_daemons_enabled(cancellation)
            .await
            .map_err(|error| error.to_string())?;
        Ok(vec![PrerequisiteState {
            prerequisite: Prerequisite::UserServices,
            met,
        }])
    }

    async fn set_up(
        &self,
        plan: &SetUpPlan,
        cancellation: CancellationToken,
    ) -> Result<(), SystemConfiguratorError> {
        let operations: Vec<CommandRequest> = set_up_arguments(plan)
            .into_iter()
            .map(|arguments| CommandRequest::new("snap".to_owned(), arguments))
            .collect();
        execute_plan(
            self.runner.as_ref(),
            &self.executor,
            PlanKind::SetUp,
            &operations,
            cancellation,
        )
        .await
        .map(|_| ())
        .map_err(|failure| failure.into_parts().1)
    }

    async fn restart_provider(
        &self,
        snap: &str,
        cancellation: CancellationToken,
    ) -> Result<(), SystemConfiguratorError> {
        let operations = [CommandRequest::new(
            "snap".to_owned(),
            restart_arguments(snap),
        )];
        execute_plan(
            self.runner.as_ref(),
            &self.executor,
            PlanKind::SetUp,
            &operations,
            cancellation,
        )
        .await
        .map(|_| ())
        .map_err(|failure| failure.into_parts().1)
    }

    async fn install_provider(
        &self,
        snap: &str,
        cancellation: CancellationToken,
    ) -> Result<Option<String>, SystemConfiguratorError> {
        self.snapd
            .install_snap(snap, cancellation)
            .await
            .map_err(|error| snapd_error_to_system_error(install_request(snap), error))
    }

    async fn install_components(
        &self,
        snap: &str,
        components: &[String],
        cancellation: CancellationToken,
    ) -> Result<Option<String>, SystemConfiguratorError> {
        self.snapd
            .install_components(snap, components, cancellation)
            .await
            .map_err(|error| {
                snapd_error_to_system_error(
                    crate::adapters::snap::install::components_request(snap),
                    error,
                )
            })
    }

    async fn remove_provider(
        &self,
        snap: &str,
        component: Option<&str>,
        cancellation: CancellationToken,
    ) -> Result<Option<String>, SystemConfiguratorError> {
        self.snapd
            .remove(snap, component, cancellation)
            .await
            .map_err(|error| {
                snapd_error_to_system_error(
                    crate::adapters::snap::install::components_request(snap),
                    error,
                )
            })
    }

    async fn activity(
        &self,
        change_id: &str,
        cancellation: CancellationToken,
    ) -> Result<ChangeInProgress, String> {
        self.snapd
            .change(change_id, cancellation)
            .await
            .map_err(|error| error.to_string())
    }
}

/// The `snap` arguments of each step of `plan`, in order.
pub fn set_up_arguments(plan: &SetUpPlan) -> Vec<Vec<String>> {
    let words = |words: &[&str]| words.iter().map(|word| (*word).to_owned()).collect();
    let flag = plan
        .prerequisites
        .then(|| words(&["set", "system", "experimental.user-daemons=true"]));
    let installs = plan
        .installs
        .iter()
        .map(|snap| words(&["install", INSTALL_FLAG, snap]));
    let connect = plan
        .connect
        .as_ref()
        .map(|snap| words(&["connect", "myna:backend", &format!("{snap}:provider")]));
    flag.into_iter().chain(installs).chain(connect).collect()
}

/// The `snap` arguments that restart `snap`'s services.
pub fn restart_arguments(snap: &str) -> Vec<String> {
    vec!["restart".to_owned(), snap.to_owned()]
}

/// How a report names a snapd request: method, path and what it asks for.
pub(super) fn snapd_request(method: &str, path: &str, what: &str) -> String {
    format!("{method} {path} ({what})")
}

pub(super) fn interface_request(request: &CommandRequest) -> String {
    snapd_request("POST", INTERFACES, &request.arguments().join(" "))
}
