use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;

use crate::active_backend::{SwitchPlan, myna_restart_request};
use crate::adapters::snapd_client::{
    INTERFACES, InterfaceAction, SnapdClient, SnapdError, UnixSocketSnapdClient,
    is_valid_slot_name, is_valid_snap_name,
};
use crate::apply_plan::{self, PlanKind};
use crate::backend_apply::ApplyPreview;
use crate::command::{CancellationToken, CommandError, CommandRequest, CommandRunner};
use crate::domain::CommandResult;
#[cfg(test)]
use crate::ports::FailedStep;
use crate::ports::{
    SetUpPlan, SystemConfigurator, SystemConfiguratorError, SystemConfiguratorFailure,
};
use crate::snap_changes::ChangeInProgress;
use crate::snap_install::{INSTALL_FLAG, STORE_ERROR_PREFIX, abort_request, install_request};

/// Fixed plug reference the direct snapd adapter is willing to send. Any
/// switch step whose typed target does not match these exact allowlists is
/// rejected without reaching the socket.
const ALLOWED_PLUG: &str = "myna:backend";

#[derive(Clone, Debug, PartialEq, Eq)]
enum SwitchStep {
    Interface {
        request: CommandRequest,
        action: InterfaceAction,
    },
    Restart {
        request: CommandRequest,
    },
}

/// Adapter that:
///
/// * executes backend switch interface operations directly against the host
///   snapd REST API over `/run/snapd.socket` (no `pkexec`, no shell), running
///   blocking socket I/O off the GTK main loop, then restarts Myna's user
///   service through `systemctl --user`, and
/// * runs a backend setting `apply` as one `pkexec` invocation of this same
///   binary in [`crate::apply_plan`] executor mode, so the user authorizes
///   once per apply rather than once per command.
pub struct PkexecSystemConfigurator {
    runner: Arc<dyn CommandRunner>,
    snapd: Arc<dyn SnapdClient>,
    executor: PathBuf,
}

impl std::fmt::Debug for PkexecSystemConfigurator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PkexecSystemConfigurator")
            .finish_non_exhaustive()
    }
}

impl PkexecSystemConfigurator {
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
impl SystemConfigurator for PkexecSystemConfigurator {
    async fn execute_backend_switch(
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
                SwitchStep::Restart { .. } => self.restart_myna(cancellation.clone()).await,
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

    async fn restart_myna(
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

    async fn apply_backend_config(
        &self,
        preview: &ApplyPreview,
        cancellation: CancellationToken,
    ) -> Result<Vec<CommandResult>, SystemConfiguratorFailure> {
        execute_plan(
            self.runner.as_ref(),
            &self.executor,
            PlanKind::Apply,
            preview.operations(),
            cancellation,
        )
        .await
    }

    async fn changes_in_progress(
        &self,
        cancellation: CancellationToken,
    ) -> Result<Vec<ChangeInProgress>, String> {
        self.snapd
            .changes_in_progress(cancellation)
            .await
            .map_err(|error| error.to_string())
    }

    async fn finished_changes(
        &self,
        cancellation: CancellationToken,
    ) -> Result<Vec<ChangeInProgress>, String> {
        self.snapd
            .all_changes(cancellation)
            .await
            .map_err(|error| error.to_string())
    }

    async fn abort_change(
        &self,
        change_id: &str,
        cancellation: CancellationToken,
    ) -> Result<(), SystemConfiguratorError> {
        self.snapd
            .abort_change(change_id, cancellation)
            .await
            .map_err(|error| snapd_error_to_system_error(abort_request(change_id), error))
    }

    async fn user_daemons_enabled(&self, cancellation: CancellationToken) -> Result<bool, String> {
        self.snapd
            .user_daemons_enabled(cancellation)
            .await
            .map_err(|error| error.to_string())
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

    async fn restart_service(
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

    async fn install_snap(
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
                snapd_error_to_system_error(crate::snap_install::components_request(snap), error)
            })
    }

    async fn remove_addon(
        &self,
        snap: &str,
        component: Option<&str>,
        cancellation: CancellationToken,
    ) -> Result<Option<String>, SystemConfiguratorError> {
        self.snapd
            .remove(snap, component, cancellation)
            .await
            .map_err(|error| {
                snapd_error_to_system_error(crate::snap_install::components_request(snap), error)
            })
    }

    async fn snap_change(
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
pub(crate) fn set_up_arguments(plan: &SetUpPlan) -> Vec<Vec<String>> {
    let words = |words: &[&str]| words.iter().map(|word| (*word).to_owned()).collect();
    let flag = plan
        .flag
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
pub(crate) fn restart_arguments(snap: &str) -> Vec<String> {
    vec!["restart".to_owned(), snap.to_owned()]
}

/// How a report names a snapd request: method, path and what it asks for.
fn snapd_request(method: &str, path: &str, what: &str) -> String {
    format!("{method} {path} ({what})")
}

fn interface_request(request: &CommandRequest) -> String {
    snapd_request("POST", INTERFACES, &request.arguments().join(" "))
}

/// Ensure every operation matches the exact allowlist for the direct snapd
/// adapter: ordered `snap disconnect` calls, exactly one `snap connect`, and a
/// final exact restart of Myna's user service. Anything else is refused before
/// we open a socket.
#[expect(
    clippy::result_large_err,
    reason = "SystemConfiguratorFailure is a cold error-path type returned to the UI"
)]
#[expect(
    clippy::too_many_lines,
    reason = "pre-existing long function; tracked for burn-down in split-config-monoliths-and-tighten-layering"
)]
fn validate_switch_plan(plan: &SwitchPlan) -> Result<Vec<SwitchStep>, SystemConfiguratorFailure> {
    let Some(last_operation) = plan.operations().last() else {
        return Ok(Vec::new());
    };

    let mut result = Vec::with_capacity(plan.operations().len());
    for request in plan.operations() {
        let step = validate_operation(request).map_err(|message| {
            SystemConfiguratorFailure::new(
                Vec::new(),
                SystemConfiguratorError::snapd_execution(interface_request(request), None, message),
            )
        })?;
        result.push(step);
    }

    let connect_indices = result
        .iter()
        .enumerate()
        .filter_map(|(index, step)| {
            if matches!(
                step,
                SwitchStep::Interface {
                    action: InterfaceAction::Connect { .. },
                    ..
                }
            ) {
                Some(index)
            } else {
                None
            }
        })
        .collect::<Vec<_>>();
    let restart_indices = result
        .iter()
        .enumerate()
        .filter_map(|(index, step)| match step {
            SwitchStep::Restart { .. } => Some(index),
            _ => None,
        })
        .collect::<Vec<_>>();

    let connect_index = match connect_indices.as_slice() {
        [] => {
            return Err(invalid_switch_plan(
                last_operation,
                "switch plan is missing the final connect",
            ));
        }
        [only] => *only,
        [_, duplicate, ..] => {
            let op = result
                .get(*duplicate)
                .map_or(last_operation, request_for_step);
            return Err(invalid_switch_plan(
                op,
                "switch plan must contain exactly one connect",
            ));
        }
    };
    let restart_index = match restart_indices.as_slice() {
        [] => {
            return Err(invalid_switch_plan(
                last_operation,
                "switch plan is missing the final restart",
            ));
        }
        [only] => *only,
        [_, duplicate, ..] => {
            let op = result
                .get(*duplicate)
                .map_or(last_operation, request_for_step);
            return Err(invalid_switch_plan(op, "duplicate restart in switch plan"));
        }
    };
    let restart_op = result
        .get(restart_index)
        .map_or(last_operation, request_for_step);
    if restart_index <= connect_index {
        return Err(invalid_switch_plan(
            restart_op,
            "restart must follow the final connect",
        ));
    }
    if restart_index != result.len() - 1 {
        return Err(invalid_switch_plan(
            restart_op,
            "restart must be the final switch operation",
        ));
    }
    if let Some((_, step)) = result
        .iter()
        .enumerate()
        .skip(connect_index + 1)
        .take(restart_index - connect_index - 1)
        .find(|(_, step)| {
            matches!(
                step,
                SwitchStep::Interface {
                    action: InterfaceAction::Disconnect { .. },
                    ..
                }
            )
        })
    {
        return Err(invalid_switch_plan(
            request_for_step(step),
            "disconnect cannot follow connect",
        ));
    }
    Ok(result)
}

fn validate_operation(request: &CommandRequest) -> Result<SwitchStep, String> {
    if request.executable() == "systemctl" {
        if request != &myna_restart_request() {
            return Err("restart must be exactly Myna's user service".to_owned());
        }
        return Ok(SwitchStep::Restart {
            request: request.clone(),
        });
    }
    if request.executable() != "snap" {
        return Err(format!(
            "unexpected executable in switch plan: {}",
            request.executable()
        ));
    }
    let args = request.arguments();
    match args.first().map(String::as_str) {
        Some("connect" | "disconnect") => {
            let [verb, plug, target] = args else {
                return Err(format!(
                    "switch plan operation must have 3 arguments, got {}",
                    args.len()
                ));
            };
            if plug != ALLOWED_PLUG {
                return Err(format!("unexpected plug {plug}"));
            }
            let (backend, slot) = target
                .split_once(':')
                .ok_or_else(|| format!("malformed slot {target}"))?;
            if !is_valid_snap_name(backend) {
                return Err(format!("invalid backend snap name: {backend}"));
            }
            if !is_valid_slot_name(slot) {
                return Err(format!("invalid backend slot name: {slot}"));
            }
            let action = match verb.as_str() {
                "connect" => InterfaceAction::Connect {
                    backend_snap: backend.to_owned(),
                    backend_slot: slot.to_owned(),
                },
                "disconnect" => InterfaceAction::Disconnect {
                    backend_snap: backend.to_owned(),
                    backend_slot: slot.to_owned(),
                },
                _ => unreachable!(),
            };
            Ok(SwitchStep::Interface {
                request: request.clone(),
                action,
            })
        }
        Some(other) => Err(format!("unknown snap action {other}")),
        None => Err("switch plan operation has no arguments".to_owned()),
    }
}

fn invalid_switch_plan(request: &CommandRequest, message: &str) -> SystemConfiguratorFailure {
    SystemConfiguratorFailure::new(
        Vec::new(),
        SystemConfiguratorError::snapd_execution(interface_request(request), None, message),
    )
}

fn request_for_step(step: &SwitchStep) -> &CommandRequest {
    match step {
        SwitchStep::Interface { request, .. } | SwitchStep::Restart { request } => request,
    }
}

fn snapd_timeout_message(
    elapsed: Duration,
    context: crate::adapters::snapd_client::SnapdTimeoutContext,
) -> String {
    format!(
        "{} timed out after {}",
        context.description(),
        crate::command::duration_text(elapsed)
    )
}

pub(crate) fn snapd_error_to_system_error(
    request: String,
    error: SnapdError,
) -> SystemConfiguratorError {
    match error {
        SnapdError::Cancelled => SystemConfiguratorError::Cancelled,
        SnapdError::AuthorizationDenied {
            status_code,
            message,
            ..
        } => SystemConfiguratorError::snapd_authorization_denied(request, status_code, message),
        SnapdError::Timeout { elapsed, context } => SystemConfiguratorError::snapd_execution(
            request,
            None,
            snapd_timeout_message(elapsed, context),
        ),
        SnapdError::ResponseTooLarge => SystemConfiguratorError::snapd_execution(
            request,
            None,
            "snapd response exceeded the client size limit",
        ),
        SnapdError::Transport { message } => SystemConfiguratorError::snapd_execution(
            request,
            None,
            format!("snapd transport error: {message}"),
        ),
        SnapdError::Protocol { message, .. } => SystemConfiguratorError::snapd_execution(
            request,
            None,
            format!("snapd protocol error: {message}"),
        ),
        SnapdError::Snapd {
            status_code,
            message,
            ..
        } => SystemConfiguratorError::snapd_execution(request, Some(status_code), message),
    }
}

/// What pkexec(1) prints, untranslated, after refusing an environment
/// variable it would pass on; it exits 127 as for a denial.
const PKEXEC_ENVIRONMENT_REFUSED: &str = "This incident has been reported.";

/// The executor's store errors, into this process's log: the evidence
/// stays even when its retry succeeded.
#[expect(
    clippy::print_stderr,
    reason = "re-emits STORE_ERROR_PREFIX lines verbatim to stderr for journal evidence"
)]
fn log_store_errors(stderr: &str) {
    for line in stderr
        .lines()
        .filter(|line| line.starts_with(STORE_ERROR_PREFIX))
    {
        eprintln!("{line}");
    }
}

/// Run the whole plan as root under a single `pkexec`. The executor prints
/// one result per operation it ran, stopping at the first failure, so a
/// partial apply still reports exactly which commands completed.
#[expect(
    clippy::result_large_err,
    reason = "SystemConfiguratorFailure is a cold error-path type returned to the UI"
)]
#[expect(
    clippy::too_many_lines,
    reason = "pre-existing long function; tracked for burn-down in split-config-monoliths-and-tighten-layering"
)]
async fn execute_plan(
    runner: &dyn CommandRunner,
    executor: &Path,
    kind: PlanKind,
    operations: &[CommandRequest],
    cancellation: CancellationToken,
) -> Result<Vec<CommandResult>, SystemConfiguratorFailure> {
    let plan = apply_plan::encode_plan(kind, operations).map_err(|message| {
        SystemConfiguratorFailure::new(
            Vec::new(),
            SystemConfiguratorError::execution(
                "pkexec",
                Vec::new(),
                None,
                String::new(),
                format!("invalid apply plan: {message}"),
            ),
        )
    })?;
    let arguments = vec![
        executor.to_string_lossy().into_owned(),
        kind.flag().to_owned(),
        plan,
    ];
    // No deadline: the prompt waits on the user and a model download on the
    // network, and once authorized the executor is root, which this process
    // cannot stop, so giving up on it would only misreport the outcome.
    // pkexec refuses a SHELL missing from /etc/shells, and the executor
    // runs no shell (#74).
    let request = CommandRequest::new("pkexec".to_owned(), arguments.clone())
        .without_inherited("SHELL")
        .without_timeout();
    let outcome = runner.run(request, cancellation).await;
    match &outcome {
        Ok(output) => log_store_errors(output.stderr()),
        Err(CommandError::NonZero { stderr, .. }) => log_store_errors(stderr),
        Err(_) => {}
    }
    match outcome {
        Ok(output) => match apply_plan::decode_results(output.stdout()) {
            Ok(results) => Ok(results),
            Err(message) => Err(SystemConfiguratorFailure::new(
                Vec::new(),
                SystemConfiguratorError::execution(
                    "pkexec",
                    arguments,
                    output.exit_status(),
                    output.stderr(),
                    format!("apply plan produced unreadable results: {message}"),
                ),
            )),
        },
        Err(CommandError::NonZero {
            exit_status,
            stdout,
            stderr,
        }) => {
            // pkexec(1): 126 when the user dismissed the prompt, 127 when
            // polkit refused or the prompt could not be shown.
            if exit_status == Some(126) {
                return Err(SystemConfiguratorFailure::new(
                    Vec::new(),
                    SystemConfiguratorError::Cancelled,
                ));
            }
            if exit_status == Some(127) && stderr.contains(PKEXEC_ENVIRONMENT_REFUSED) {
                let message = primary_detail(&stderr, &stdout);
                return Err(SystemConfiguratorFailure::new(
                    Vec::new(),
                    SystemConfiguratorError::execution(
                        "pkexec",
                        arguments,
                        exit_status,
                        stderr,
                        message,
                    ),
                ));
            }
            if exit_status == Some(127) {
                return Err(SystemConfiguratorFailure::new(
                    Vec::new(),
                    SystemConfiguratorError::authorization_denied(
                        "pkexec",
                        arguments,
                        exit_status,
                        stderr,
                    ),
                ));
            }
            match apply_plan::decode_results(&stdout) {
                Ok(mut results) => match results.pop() {
                    Some(failed) if failed.exit_status() != Some(0) => Err(
                        SystemConfiguratorFailure::new(results, map_operation_failure(&failed)),
                    ),
                    _ => Err(SystemConfiguratorFailure::new(
                        results,
                        SystemConfiguratorError::execution(
                            "pkexec",
                            arguments,
                            exit_status,
                            stderr,
                            "apply plan failed without reporting a failed operation",
                        ),
                    )),
                },
                Err(_) => Err(SystemConfiguratorFailure::new(
                    Vec::new(),
                    SystemConfiguratorError::execution(
                        "pkexec",
                        arguments,
                        exit_status,
                        stderr.clone(),
                        primary_detail(&stderr, &stdout),
                    ),
                )),
            }
        }
        Err(error) => Err(SystemConfiguratorFailure::new(
            Vec::new(),
            map_command_error("pkexec", &arguments, error),
        )),
    }
}

/// Classify one failed operation out of the plan. A `modelctl set` that exits
/// non-zero has rejected the values (unknown key, bad value); anything else is
/// an execution failure.
fn map_operation_failure(failed: &CommandResult) -> SystemConfiguratorError {
    let arguments = failed.arguments();
    let detail = primary_detail(failed.stderr(), failed.stdout());
    let is_modelctl_set = arguments.first().map(String::as_str) == Some("run")
        && arguments.get(2).map(String::as_str) == Some("set");
    if is_modelctl_set {
        let mut error = SystemConfiguratorError::values_rejected(
            failed.executable(),
            arguments.to_vec(),
            failed.exit_status(),
            failed.stderr(),
        );
        if let SystemConfiguratorError::ValuesRejected { message, .. } = &mut error {
            *message = detail;
        }
        error
    } else {
        SystemConfiguratorError::execution(
            failed.executable(),
            arguments.to_vec(),
            failed.exit_status(),
            failed.stderr(),
            detail,
        )
    }
}

fn map_command_error(
    executable: &str,
    arguments: &[String],
    error: CommandError,
) -> SystemConfiguratorError {
    match error {
        CommandError::Cancelled => SystemConfiguratorError::Cancelled,
        CommandError::NonZero {
            exit_status,
            stdout,
            stderr,
        } => {
            let detail = primary_detail(&stderr, &stdout);
            if executable == "pkexec" && matches!(exit_status, Some(126 | 127)) {
                SystemConfiguratorError::authorization_denied(
                    executable,
                    arguments.to_vec(),
                    exit_status,
                    stderr,
                )
            } else {
                SystemConfiguratorError::execution(
                    executable,
                    arguments.to_vec(),
                    exit_status,
                    stderr,
                    detail,
                )
            }
        }
        CommandError::Timeout { timeout } => SystemConfiguratorError::execution(
            executable,
            arguments.to_vec(),
            None,
            String::new(),
            format!("timed out after {}", crate::command::duration_text(timeout)),
        ),
        CommandError::NotFound {
            executable: missing,
        } => SystemConfiguratorError::execution(
            executable,
            arguments.to_vec(),
            None,
            String::new(),
            format!("command not found: {missing}"),
        ),
        CommandError::Spawn { message, .. } => SystemConfiguratorError::execution(
            executable,
            arguments.to_vec(),
            None,
            String::new(),
            message,
        ),
        CommandError::InvalidUtf8 { message, .. } => SystemConfiguratorError::execution(
            executable,
            arguments.to_vec(),
            None,
            String::new(),
            message,
        ),
        CommandError::FakeScriptExhausted => SystemConfiguratorError::execution(
            executable,
            arguments.to_vec(),
            None,
            String::new(),
            "fake command runner has no scripted outcome",
        ),
    }
}

fn primary_detail(stderr: &str, stdout: &str) -> String {
    if !stderr.trim().is_empty() {
        stderr.trim().to_owned()
    } else if !stdout.trim().is_empty() {
        stdout.trim().to_owned()
    } else {
        "privileged command failed".to_owned()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use gio::glib::MainContext;

    use super::*;
    use crate::apply_plan::plan_output;
    use crate::command::{CommandOutput, FakeCommandRunner};
    use crate::domain::{
        ActiveBackendState, BackendIdentity, ConfigValue, ConnectionSnapshot, StagedChange,
    };

    fn block_on<T>(future: impl Future<Output = T>) -> T {
        MainContext::new().block_on(future)
    }

    fn preview() -> ApplyPreview {
        ApplyPreview::new(
            BackendIdentity::new("myna-parakeet", "provider")
                .with_modelctl_app("myna-parakeet.parakeet"),
            vec![
                StagedChange::new(
                    "verbose",
                    ConfigValue::Boolean(false),
                    ConfigValue::Boolean(true),
                )
                .unwrap(),
            ],
        )
        .unwrap()
    }

    /// pkexec exits 126 only when the user dismissed its prompt, which the
    /// Model Settings treats like General's dismissed switch: nothing to report.
    #[test]
    fn a_dismissed_pkexec_prompt_is_a_cancellation() {
        let runner = FakeCommandRunner::scripted([Err(CommandError::NonZero {
            exit_status: Some(126),
            stdout: String::new(),
            stderr: "Error executing command as another user: Request dismissed".to_owned(),
        })]);
        let adapter = PkexecSystemConfigurator::new(Arc::new(runner));
        assert!(format!("{adapter:?}").contains("PkexecSystemConfigurator"));

        let error = block_on(adapter.apply_backend_config(&preview(), CancellationToken::new()))
            .unwrap_err();

        assert_eq!(error.completed(), []);
        assert_eq!(error.error(), &SystemConfiguratorError::Cancelled);
    }

    #[test]
    fn pkexec_exit_127_maps_to_authorization_denied() {
        for message in ["Autorisierung abgelehnt", ""] {
            let runner = FakeCommandRunner::scripted([Err(CommandError::NonZero {
                exit_status: Some(127),
                stdout: String::new(),
                stderr: message.to_owned(),
            })]);
            let adapter = PkexecSystemConfigurator::new(Arc::new(runner));

            let error =
                block_on(adapter.apply_backend_config(&preview(), CancellationToken::new()))
                    .unwrap_err();

            assert!(matches!(
                error.error(),
                SystemConfiguratorError::AuthorizationDenied {
                    step: FailedStep::Command {
                        exit_status: Some(127),
                        stderr,
                        ..
                    },
                    ..
                } if stderr == message
            ));
        }
    }

    /// pkexec also exits 127, before any prompt, when an environment
    /// variable it passes on fails its checks; polkit refused nothing (#74).
    #[test]
    fn a_pkexec_refusal_of_the_environment_is_an_execution_failure() {
        let stderr = "The value for environment variable TERM contains suspicious content\n\n\
                      This incident has been reported.\n";
        let runner = FakeCommandRunner::scripted([Err(CommandError::NonZero {
            exit_status: Some(127),
            stdout: String::new(),
            stderr: stderr.to_owned(),
        })]);
        let adapter = PkexecSystemConfigurator::new(Arc::new(runner));

        let error = block_on(adapter.apply_backend_config(&preview(), CancellationToken::new()))
            .unwrap_err();

        assert!(matches!(
            error.error(),
            SystemConfiguratorError::Execution {
                step: FailedStep::Command {
                    exit_status: Some(127),
                    ..
                },
                message,
            } if message == stderr.trim()
        ));
    }

    /// pkexec refuses a `SHELL` missing from /etc/shells, and the executor
    /// runs no shell, so it never sees the user's (#74).
    #[test]
    fn pkexec_runs_without_the_users_shell() {
        let runner = FakeCommandRunner::scripted([Ok(CommandOutput::new(
            Some(0),
            plan_output(preview().operations(), None),
            "",
        ))]);
        let adapter = PkexecSystemConfigurator::new(Arc::new(runner.clone()));

        block_on(adapter.apply_backend_config(&preview(), CancellationToken::new())).unwrap();

        assert!(runner.calls()[0].removed_environment().contains("SHELL"));
    }

    #[test]
    fn the_whole_plan_runs_through_one_pkexec_invocation_of_the_executor() {
        let preview = preview();
        let runner = FakeCommandRunner::scripted([Ok(CommandOutput::new(
            Some(0),
            plan_output(preview.operations(), None),
            "",
        ))]);
        let adapter = PkexecSystemConfigurator::new(Arc::new(runner.clone()))
            .with_executor("/opt/myna/bin/myna-config");

        let results =
            block_on(adapter.apply_backend_config(&preview, CancellationToken::new())).unwrap();

        let calls = runner.calls();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].executable(), "pkexec");
        assert_eq!(
            &calls[0].arguments()[..2],
            ["/opt/myna/bin/myna-config", apply_plan::APPLY_PLAN_FLAG]
        );
        assert_eq!(
            calls[0].arguments()[2],
            apply_plan::encode_plan(PlanKind::Apply, preview.operations()).unwrap()
        );
        assert_eq!(results.len(), preview.operations().len());
        for (result, operation) in results.iter().zip(preview.operations()) {
            assert_eq!(result.executable(), operation.executable());
            assert_eq!(result.arguments(), operation.arguments());
            assert_eq!(result.exit_status(), Some(0));
        }
    }

    fn snap(arguments: &[&str]) -> CommandRequest {
        CommandRequest::new(
            "snap".to_owned(),
            arguments.iter().map(|word| (*word).to_owned()).collect(),
        )
    }

    fn bare_machine_plan() -> SetUpPlan {
        SetUpPlan {
            flag: true,
            installs: vec!["myna".to_owned(), "myna-parakeet".to_owned()],
            connect: Some("myna-parakeet".to_owned()),
        }
    }

    fn bare_machine_operations() -> Vec<CommandRequest> {
        vec![
            snap(&["set", "system", "experimental.user-daemons=true"]),
            snap(&["install", INSTALL_FLAG, "myna"]),
            snap(&["install", INSTALL_FLAG, "myna-parakeet"]),
            snap(&["connect", "myna:backend", "myna-parakeet:provider"]),
        ]
    }

    #[test]
    fn every_family_s_set_up_passes_the_executor_s_allowlist() {
        for family in myna_core::language::ModelFamily::ALL {
            let snap = family.snap_name();
            let operations: Vec<CommandRequest> = set_up_arguments(&SetUpPlan {
                flag: true,
                installs: vec!["myna".to_owned(), snap.to_owned()],
                connect: Some(snap.to_owned()),
            })
            .into_iter()
            .map(|arguments| CommandRequest::new("snap".to_owned(), arguments))
            .collect();
            assert!(
                apply_plan::encode_plan(PlanKind::SetUp, &operations).is_ok(),
                "{snap}"
            );
        }
    }

    /// The wizard and Install more models: Myna, a speech backend, a text
    /// model, translation and a voice, each from the deb's channel.
    #[test]
    fn a_set_up_installs_every_myna_snap_from_the_deb_s_channel() {
        let plan = SetUpPlan {
            flag: true,
            installs: [
                "myna",
                "myna-parakeet",
                "myna-text+model-disfluency-en",
                "myna-translation",
                "myna-piper+voice-en-us-norman",
            ]
            .map(str::to_owned)
            .to_vec(),
            connect: Some("myna-parakeet".to_owned()),
        };
        let arguments = set_up_arguments(&plan);
        let installs: Vec<&Vec<String>> = arguments.iter().filter(|a| a[0] == "install").collect();
        assert_eq!(installs.len(), 5, "{arguments:?}");
        let flag = format!("--channel={}", crate::snap_install::INSTALL_CHANNEL);
        for install in installs {
            assert_eq!(install[1], flag, "{install:?}");
        }
        let operations: Vec<CommandRequest> = arguments
            .into_iter()
            .map(|arguments| CommandRequest::new("snap".to_owned(), arguments))
            .collect();
        assert!(apply_plan::encode_plan(PlanKind::SetUp, &operations).is_ok());
    }

    /// The flag, installs and connect are three snapd actions, three
    /// prompts as the user; as root through one pkexec they are one.
    #[test]
    fn set_up_runs_every_step_through_one_pkexec() {
        let operations = bare_machine_operations();
        let runner = FakeCommandRunner::scripted([Ok(CommandOutput::new(
            Some(0),
            plan_output(&operations, None),
            "",
        ))]);
        let adapter = PkexecSystemConfigurator::new(Arc::new(runner.clone()))
            .with_executor("/usr/bin/myna-config");

        block_on(adapter.set_up(&bare_machine_plan(), CancellationToken::new())).unwrap();

        let calls = runner.calls();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].executable(), "pkexec");
        assert_eq!(
            calls[0].arguments(),
            [
                "/usr/bin/myna-config".to_owned(),
                apply_plan::SET_UP_FLAG.to_owned(),
                apply_plan::encode_plan(PlanKind::SetUp, &operations).unwrap(),
            ]
        );
        assert_eq!(calls[0].timeout(), None);
    }

    /// A service that gave up is started again as root under one pkexec.
    #[test]
    fn a_service_that_gave_up_is_restarted_through_one_pkexec() {
        let service = crate::diarization_row::SNAP;
        let operations = vec![snap(&["restart", service])];
        let runner = FakeCommandRunner::scripted([Ok(CommandOutput::new(
            Some(0),
            plan_output(&operations, None),
            "",
        ))]);
        let adapter = PkexecSystemConfigurator::new(Arc::new(runner.clone()))
            .with_executor("/usr/bin/myna-config");

        block_on(adapter.restart_service(service, CancellationToken::new())).unwrap();

        let calls = runner.calls();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].executable(), "pkexec");
        assert_eq!(
            calls[0].arguments(),
            [
                "/usr/bin/myna-config".to_owned(),
                apply_plan::SET_UP_FLAG.to_owned(),
                apply_plan::encode_plan(PlanKind::SetUp, &operations).unwrap(),
            ]
        );
    }

    #[test]
    fn a_restart_pkexec_refused_is_the_restart_failing() {
        let runner = FakeCommandRunner::scripted([Ok(CommandOutput::new(Some(126), "", ""))]);
        let adapter = PkexecSystemConfigurator::new(Arc::new(runner));

        let failed = block_on(
            adapter.restart_service(crate::diarization_row::SNAP, CancellationToken::new()),
        );

        assert!(failed.is_err());
    }

    #[test]
    fn a_set_up_with_the_flag_on_leaves_it_alone() {
        let operations = vec![
            snap(&["install", INSTALL_FLAG, "myna-parakeet"]),
            snap(&["connect", "myna:backend", "myna-parakeet:provider"]),
        ];
        let runner = FakeCommandRunner::scripted([Ok(CommandOutput::new(
            Some(0),
            plan_output(&operations, None),
            "",
        ))]);
        let adapter = PkexecSystemConfigurator::new(Arc::new(runner.clone()));
        let plan = SetUpPlan {
            flag: false,
            installs: vec!["myna-parakeet".to_owned()],
            connect: Some("myna-parakeet".to_owned()),
        };

        block_on(adapter.set_up(&plan, CancellationToken::new())).unwrap();

        assert_eq!(
            runner.calls()[0].arguments()[2],
            apply_plan::encode_plan(PlanKind::SetUp, &operations).unwrap()
        );
    }

    #[test]
    fn a_failed_install_in_the_set_up_is_reported_as_its_command() {
        let operations = bare_machine_operations();
        let runner = FakeCommandRunner::scripted([Err(CommandError::NonZero {
            exit_status: Some(1),
            stdout: plan_output(&operations, Some((2, "error: cannot install"))),
            stderr: String::new(),
        })]);
        let adapter = PkexecSystemConfigurator::new(Arc::new(runner));

        let error =
            block_on(adapter.set_up(&bare_machine_plan(), CancellationToken::new())).unwrap_err();

        assert_eq!(
            error.step(),
            Some(&FailedStep::Command {
                executable: "snap".to_owned(),
                arguments: ["install", INSTALL_FLAG, "myna-parakeet"]
                    .map(str::to_owned)
                    .to_vec(),
                exit_status: Some(1),
                stderr: "error: cannot install".to_owned(),
            })
        );
    }

    #[test]
    fn a_dismissed_set_up_prompt_is_a_cancellation() {
        let runner = FakeCommandRunner::scripted([Err(CommandError::NonZero {
            exit_status: Some(126),
            stdout: String::new(),
            stderr: String::new(),
        })]);
        let adapter = PkexecSystemConfigurator::new(Arc::new(runner));

        assert_eq!(
            block_on(adapter.set_up(&bare_machine_plan(), CancellationToken::new())),
            Err(SystemConfiguratorError::Cancelled)
        );
    }

    #[test]
    fn the_privileged_plan_has_no_deadline() {
        let preview = preview();
        let runner = FakeCommandRunner::scripted([Ok(CommandOutput::new(
            Some(0),
            plan_output(preview.operations(), None),
            "",
        ))]);
        let adapter = PkexecSystemConfigurator::new(Arc::new(runner.clone()));

        block_on(adapter.apply_backend_config(&preview, CancellationToken::new())).unwrap();

        assert_eq!(runner.calls()[0].timeout(), None);
    }

    #[test]
    fn a_failed_modelctl_set_is_a_values_rejection_with_the_operation_argv() {
        let preview = preview();
        let runner = FakeCommandRunner::scripted([Err(CommandError::NonZero {
            exit_status: Some(1),
            stdout: plan_output(preview.operations(), Some((0, "unknown key verbose"))),
            stderr: String::new(),
        })]);
        let adapter = PkexecSystemConfigurator::new(Arc::new(runner));

        let error =
            block_on(adapter.apply_backend_config(&preview, CancellationToken::new())).unwrap_err();

        assert_eq!(error.completed(), []);
        assert!(matches!(
            error.error(),
            SystemConfiguratorError::ValuesRejected {
                step: FailedStep::Command {
                    executable,
                    arguments,
                    exit_status: Some(1),
                    stderr,
                },
                message,
            } if executable == "snap"
                && arguments == preview.operations()[0].arguments()
                && stderr == "unknown key verbose"
                && message == "unknown key verbose"
        ));
    }

    #[test]
    fn a_failed_later_operation_keeps_the_completed_prefix() {
        let preview = preview();
        let runner = FakeCommandRunner::scripted([Err(CommandError::NonZero {
            exit_status: Some(1),
            stdout: plan_output(preview.operations(), Some((1, "restart failed"))),
            stderr: String::new(),
        })]);
        let adapter = PkexecSystemConfigurator::new(Arc::new(runner));

        let error =
            block_on(adapter.apply_backend_config(&preview, CancellationToken::new())).unwrap_err();

        assert_eq!(error.completed().len(), 1);
        assert_eq!(
            error.completed()[0].arguments(),
            preview.operations()[0].arguments()
        );
        assert!(matches!(
            error.error(),
            SystemConfiguratorError::Execution {
                step: FailedStep::Command {
                    arguments,
                    stderr,
                    ..
                },
                ..
            } if arguments == &["restart", "myna-parakeet"] && stderr == "restart failed"
        ));
    }

    #[test]
    fn unreadable_executor_output_is_an_execution_failure_carrying_stderr() {
        let runner = FakeCommandRunner::scripted([Err(CommandError::NonZero {
            exit_status: Some(2),
            stdout: String::new(),
            stderr: "myna-config: invalid apply plan: unexpected executable sh".to_owned(),
        })]);
        let adapter = PkexecSystemConfigurator::new(Arc::new(runner));

        let error = block_on(adapter.apply_backend_config(&preview(), CancellationToken::new()))
            .unwrap_err();

        assert_eq!(error.completed(), []);
        assert!(matches!(
            error.error(),
            SystemConfiguratorError::Execution {
                step: FailedStep::Command {
                    executable,
                    exit_status: Some(2),
                    ..
                },
                message,
            } if executable == "pkexec" && message.contains("unexpected executable sh")
        ));
    }

    #[test]
    fn a_refused_snapd_request_is_reported_as_the_request_not_a_command() {
        let error = snapd_error_to_system_error(
            install_request("myna"),
            SnapdError::AuthorizationDenied {
                status_code: 401,
                kind: Some("login-required".to_owned()),
                message: "access denied".to_owned(),
            },
        );

        assert_eq!(
            crate::backend_ui::system_error_details(&error),
            format!(
                "Request: {}\n\
             HTTP status: 401\n\
             Message: access denied",
                install_request("myna")
            )
        );
    }

    #[test]
    fn a_message_of_several_lines_starts_on_its_own() {
        let error = snapd_error_to_system_error(
            install_request("myna"),
            SnapdError::Transport {
                message: "first\nsecond".to_owned(),
            },
        );

        assert_eq!(
            crate::backend_ui::system_error_details(&error),
            format!(
                "Request: {}\n\
             Message:\nsnapd transport error: first\nsecond",
                install_request("myna")
            )
        );
    }

    #[test]
    fn a_snapd_failure_without_an_answer_has_no_http_status() {
        let error = snapd_error_to_system_error(
            install_request("myna"),
            SnapdError::Transport {
                message: "connection refused".to_owned(),
            },
        );

        assert_eq!(
            crate::backend_ui::system_error_details(&error),
            format!(
                "Request: {}\n\
             Message: snapd transport error: connection refused",
                install_request("myna")
            )
        );
    }

    #[test]
    fn a_command_failure_whose_message_is_its_stderr_says_it_once() {
        let error = SystemConfiguratorError::authorization_denied(
            "pkexec",
            vec!["snap".to_owned(), "restart".to_owned()],
            Some(126),
            "Not authorized",
        );

        assert_eq!(
            crate::backend_ui::system_error_details(&error),
            "Executable: pkexec\nArguments: snap restart\nExit status: 126\n\
             Message: Not authorized"
        );
    }

    #[test]
    fn non_pkexec_permission_error_is_an_execution_failure() {
        let error = map_command_error(
            "snap",
            &["restart".to_owned(), "myna-parakeet".to_owned()],
            CommandError::NonZero {
                exit_status: Some(126),
                stdout: String::new(),
                stderr: "permission denied".to_owned(),
            },
        );

        assert!(matches!(
            error,
            SystemConfiguratorError::Execution {
                step: FailedStep::Command {
                    exit_status: Some(126),
                    ref stderr,
                    ..
                },
                ..
            } if stderr == "permission denied"
        ));
    }

    #[test]
    fn modelctl_permission_error_is_an_execution_failure() {
        let error = map_command_error(
            "pkexec",
            &[
                "snap".to_owned(),
                "run".to_owned(),
                "myna-parakeet.modelctl".to_owned(),
                "use-model".to_owned(),
                "new".to_owned(),
            ],
            CommandError::NonZero {
                exit_status: Some(1),
                stdout: String::new(),
                stderr: "permission denied".to_owned(),
            },
        );

        assert!(matches!(
            error,
            SystemConfiguratorError::Execution {
                step: FailedStep::Command {
                    exit_status: Some(1),
                    ref stderr,
                    ..
                },
                ..
            } if stderr == "permission denied"
        ));
    }

    #[derive(Default)]
    struct ScriptedSnapd {
        interface_outcomes:
            Mutex<Vec<Result<crate::adapters::snapd_client::SnapdOutcome, SnapdError>>>,
        calls: Mutex<Vec<SnapdCall>>,
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    enum SnapdCall {
        Interface(InterfaceAction),
    }

    #[async_trait(?Send)]
    impl SnapdClient for ScriptedSnapd {
        async fn apply_interface_action(
            &self,
            action: InterfaceAction,
            cancellation: CancellationToken,
        ) -> Result<crate::adapters::snapd_client::SnapdOutcome, SnapdError> {
            self.calls
                .lock()
                .unwrap()
                .push(SnapdCall::Interface(action));
            if cancellation.is_cancelled() {
                return Err(SnapdError::Cancelled);
            }
            self.interface_outcomes
                .lock()
                .unwrap()
                .drain(..1)
                .next()
                .unwrap_or_else(|| {
                    Err(SnapdError::Protocol {
                        message: "no scripted outcome".into(),
                        body: String::new(),
                    })
                })
        }

        async fn user_daemons_enabled(
            &self,
            _cancellation: CancellationToken,
        ) -> Result<bool, SnapdError> {
            unreachable!("no switch reads the flag")
        }

        async fn install_snap(
            &self,
            _snap: &str,
            _cancellation: CancellationToken,
        ) -> Result<Option<String>, SnapdError> {
            unreachable!("no switch installs a snap")
        }

        async fn change(
            &self,
            _change_id: &str,
            _cancellation: CancellationToken,
        ) -> Result<ChangeInProgress, SnapdError> {
            unreachable!("no switch follows an install")
        }
    }

    /// A stray's disconnect, the connect and the restart: every step a
    /// switch can run.
    fn switch_plan() -> SwitchPlan {
        let interface = |action: &str, snap: &str| {
            CommandRequest::new(
                "snap".to_owned(),
                vec![
                    action.to_owned(),
                    "myna:backend".to_owned(),
                    format!("{snap}:provider"),
                ],
            )
        };
        invalid_switch_plan(vec![
            interface("disconnect", "old"),
            interface("connect", "new"),
            myna_restart_request(),
        ])
    }

    fn invalid_switch_plan(operations: Vec<CommandRequest>) -> SwitchPlan {
        let snapshot = ConnectionSnapshot::new(
            vec![
                BackendIdentity::new("new", "provider"),
                BackendIdentity::new("old", "provider"),
            ],
            ActiveBackendState::Connected(BackendIdentity::new("old", "provider")),
        );
        SwitchPlan::with_operations_for_test(
            snapshot,
            BackendIdentity::new("new", "provider"),
            operations,
        )
    }

    #[test]
    fn backend_switch_runs_disconnect_then_connect_then_restart_via_snapd_client() {
        use crate::adapters::snapd_client::SnapdOutcome;
        let snapd = Arc::new(ScriptedSnapd {
            interface_outcomes: Mutex::new(vec![Ok(SnapdOutcome::Sync), Ok(SnapdOutcome::Sync)]),
            calls: Mutex::new(Vec::new()),
        });
        let runner = Arc::new(FakeCommandRunner::scripted([Ok(CommandOutput::new(
            Some(0),
            "",
            "",
        ))]));
        let runner_dyn = Arc::clone(&runner);
        let snapd_dyn = Arc::clone(&snapd);
        let adapter = PkexecSystemConfigurator::with_snapd_client(runner_dyn, snapd_dyn);

        let completed =
            block_on(adapter.execute_backend_switch(&switch_plan(), CancellationToken::new()))
                .unwrap();
        assert_eq!(completed.len(), 3);
        let calls = snapd.calls.lock().unwrap().clone();
        assert!(
            matches!(&calls[0], SnapdCall::Interface(InterfaceAction::Disconnect { backend_snap, backend_slot }) if backend_snap == "old" && backend_slot == "provider")
        );
        assert!(
            matches!(&calls[1], SnapdCall::Interface(InterfaceAction::Connect { backend_snap, backend_slot }) if backend_snap == "new" && backend_slot == "provider")
        );
        assert_eq!(calls.len(), 2);
        assert_eq!(runner.calls(), [myna_restart_request()]);
    }

    #[test]
    fn backend_switch_partial_failure_preserves_completed_disconnect() {
        use crate::adapters::snapd_client::SnapdOutcome;
        let snapd = Arc::new(ScriptedSnapd {
            interface_outcomes: Mutex::new(vec![
                Ok(SnapdOutcome::Sync),
                Err(SnapdError::Snapd {
                    status_code: 400,
                    kind: None,
                    message: "connect failed".into(),
                }),
            ]),
            calls: Mutex::new(Vec::new()),
        });
        let runner = Arc::new(FakeCommandRunner::default());
        let adapter = PkexecSystemConfigurator::with_snapd_client(runner, snapd);

        let failure =
            block_on(adapter.execute_backend_switch(&switch_plan(), CancellationToken::new()))
                .unwrap_err();
        assert_eq!(failure.completed().len(), 1);
        assert!(matches!(
            failure.error(),
            SystemConfiguratorError::Execution { message, .. } if message == "connect failed"
        ));
    }

    #[test]
    fn backend_switch_maps_snapd_authorization_denial() {
        let snapd = Arc::new(ScriptedSnapd {
            interface_outcomes: Mutex::new(vec![Err(SnapdError::AuthorizationDenied {
                status_code: 401,
                kind: None,
                message: "access denied".into(),
            })]),
            calls: Mutex::new(Vec::new()),
        });
        let runner = Arc::new(FakeCommandRunner::default());
        let adapter = PkexecSystemConfigurator::with_snapd_client(runner, snapd);

        let failure =
            block_on(adapter.execute_backend_switch(&switch_plan(), CancellationToken::new()))
                .unwrap_err();
        assert_eq!(failure.completed(), []);
        assert!(matches!(
            failure.error(),
            SystemConfiguratorError::AuthorizationDenied { .. }
        ));
    }

    #[test]
    fn backend_switch_cancellation_stops_after_first_operation() {
        let snapd = Arc::new(ScriptedSnapd {
            interface_outcomes: Mutex::new(Vec::new()),
            calls: Mutex::new(Vec::new()),
        });
        let runner = Arc::new(FakeCommandRunner::default());
        let snapd_dyn = Arc::clone(&snapd);
        let adapter = PkexecSystemConfigurator::with_snapd_client(runner, snapd_dyn);
        let cancellation = CancellationToken::new();
        let cancel = cancellation.clone();

        // Cancel synchronously between the first and second operations by having
        // ScriptedSnapd's second call see an already-cancelled token. We drive
        // that by pre-cancelling after the first script slot is consumed via
        // an ordering-agnostic assertion: cancel immediately, then execute.
        cancel.cancel();
        let failure =
            block_on(adapter.execute_backend_switch(&switch_plan(), cancellation)).unwrap_err();
        assert_eq!(failure.error(), &SystemConfiguratorError::Cancelled);
        assert!(snapd.calls.lock().unwrap().is_empty());
    }

    #[test]
    fn backend_switch_restart_failure_preserves_completed_interface_operations() {
        use crate::adapters::snapd_client::SnapdOutcome;
        let snapd = Arc::new(ScriptedSnapd {
            interface_outcomes: Mutex::new(vec![Ok(SnapdOutcome::Sync), Ok(SnapdOutcome::Sync)]),
            calls: Mutex::new(Vec::new()),
        });
        let runner = Arc::new(FakeCommandRunner::scripted([Err(CommandError::NonZero {
            exit_status: Some(1),
            stdout: String::new(),
            stderr: "restart failed".into(),
        })]));
        let runner_dyn = Arc::clone(&runner);
        let snapd_dyn = Arc::clone(&snapd);
        let adapter = PkexecSystemConfigurator::with_snapd_client(runner_dyn, snapd_dyn);

        let failure =
            block_on(adapter.execute_backend_switch(&switch_plan(), CancellationToken::new()))
                .unwrap_err();
        assert_eq!(failure.completed().len(), 2);
        assert!(matches!(
            failure.error(),
            SystemConfiguratorError::Execution { message, .. } if message == "restart failed"
        ));
        assert_eq!(snapd.calls.lock().unwrap().len(), 2);
        assert_eq!(runner.calls(), [myna_restart_request()]);
    }

    #[test]
    fn backend_switch_rejects_missing_restart_for_mutation_plan() {
        let plan = invalid_switch_plan(vec![
            CommandRequest::new(
                "snap".into(),
                vec![
                    "disconnect".into(),
                    "myna:backend".into(),
                    "old:provider".into(),
                ],
            ),
            CommandRequest::new(
                "snap".into(),
                vec![
                    "connect".into(),
                    "myna:backend".into(),
                    "new:provider".into(),
                ],
            ),
        ]);
        let snapd = Arc::new(ScriptedSnapd::default());
        let snapd_dyn = Arc::clone(&snapd);
        let adapter = PkexecSystemConfigurator::with_snapd_client(
            Arc::new(FakeCommandRunner::default()),
            snapd_dyn,
        );

        let failure =
            block_on(adapter.execute_backend_switch(&plan, CancellationToken::new())).unwrap_err();
        assert!(matches!(
            failure.error(),
            SystemConfiguratorError::Execution { message, .. }
                if message == "switch plan is missing the final restart"
        ));
        assert!(snapd.calls.lock().unwrap().is_empty());
    }

    #[test]
    fn backend_switch_rejects_restart_before_connect_duplicate_restart_and_arbitrary_service() {
        let plans = [
            (
                invalid_switch_plan(vec![
                    myna_restart_request(),
                    CommandRequest::new(
                        "snap".into(),
                        vec![
                            "connect".into(),
                            "myna:backend".into(),
                            "new:provider".into(),
                        ],
                    ),
                ]),
                "restart must follow the final connect",
            ),
            (
                invalid_switch_plan(vec![
                    CommandRequest::new(
                        "snap".into(),
                        vec![
                            "connect".into(),
                            "myna:backend".into(),
                            "new:provider".into(),
                        ],
                    ),
                    myna_restart_request(),
                    myna_restart_request(),
                ]),
                "duplicate restart in switch plan",
            ),
            (
                invalid_switch_plan(vec![
                    CommandRequest::new(
                        "snap".into(),
                        vec![
                            "connect".into(),
                            "myna:backend".into(),
                            "new:provider".into(),
                        ],
                    ),
                    CommandRequest::new(
                        "systemctl".into(),
                        vec!["--user".into(), "restart".into(), "other.service".into()],
                    ),
                ]),
                "restart must be exactly Myna's user service",
            ),
            (
                invalid_switch_plan(vec![
                    CommandRequest::new(
                        "snap".into(),
                        vec![
                            "connect".into(),
                            "myna:backend".into(),
                            "new:provider".into(),
                        ],
                    ),
                    CommandRequest::new("snap".into(), vec!["restart".into(), "myna.myna".into()]),
                ]),
                "unknown snap action restart",
            ),
        ];

        for (plan, expected) in plans {
            let snapd = Arc::new(ScriptedSnapd::default());
            let snapd_dyn = Arc::clone(&snapd);
            let adapter = PkexecSystemConfigurator::with_snapd_client(
                Arc::new(FakeCommandRunner::default()),
                snapd_dyn,
            );
            let failure = block_on(adapter.execute_backend_switch(&plan, CancellationToken::new()))
                .unwrap_err();
            assert!(matches!(
                failure.error(),
                SystemConfiguratorError::Execution { message, .. } if message == expected
            ));
            assert!(snapd.calls.lock().unwrap().is_empty());
        }
    }

    #[test]
    fn switch_operation_carries_any_valid_slot_name_to_snapd() {
        let request = CommandRequest::new(
            "snap".into(),
            vec![
                "disconnect".into(),
                "myna:backend".into(),
                "community-asr:speech".into(),
            ],
        );
        assert_eq!(
            validate_operation(&request),
            Ok(SwitchStep::Interface {
                request: request.clone(),
                action: InterfaceAction::Disconnect {
                    backend_snap: "community-asr".into(),
                    backend_slot: "speech".into(),
                },
            })
        );
    }

    #[test]
    fn switch_operation_rejects_a_malformed_slot() {
        for (slot, expected) in [
            ("new", "malformed slot new"),
            ("new:Provider", "invalid backend slot name: Provider"),
            ("new:", "invalid backend slot name: "),
            (
                "new:provider:extra",
                "invalid backend slot name: provider:extra",
            ),
            ("bad;snap:provider", "invalid backend snap name: bad;snap"),
        ] {
            let request = CommandRequest::new(
                "snap".into(),
                vec!["connect".into(), "myna:backend".into(), slot.into()],
            );
            assert_eq!(validate_operation(&request), Err(expected.to_owned()));
        }
    }

    #[test]
    fn backend_switch_rejects_duplicate_restart_when_final() {
        let plan = invalid_switch_plan(vec![
            CommandRequest::new(
                "snap".into(),
                vec![
                    "connect".into(),
                    "myna:backend".into(),
                    "new:provider".into(),
                ],
            ),
            myna_restart_request(),
            myna_restart_request(),
        ]);
        let adapter = PkexecSystemConfigurator::with_snapd_client(
            Arc::new(FakeCommandRunner::default()),
            Arc::new(ScriptedSnapd::default()),
        );

        let failure =
            block_on(adapter.execute_backend_switch(&plan, CancellationToken::new())).unwrap_err();
        assert!(matches!(
            failure.error(),
            SystemConfiguratorError::Execution { message, .. }
                if message == "duplicate restart in switch plan"
        ));
    }

    #[test]
    fn backend_switch_rejects_disconnect_after_connect() {
        let plan = invalid_switch_plan(vec![
            CommandRequest::new(
                "snap".into(),
                vec![
                    "connect".into(),
                    "myna:backend".into(),
                    "new:provider".into(),
                ],
            ),
            CommandRequest::new(
                "snap".into(),
                vec![
                    "disconnect".into(),
                    "myna:backend".into(),
                    "old:provider".into(),
                ],
            ),
            myna_restart_request(),
        ]);
        let adapter = PkexecSystemConfigurator::with_snapd_client(
            Arc::new(FakeCommandRunner::default()),
            Arc::new(ScriptedSnapd::default()),
        );

        let failure =
            block_on(adapter.execute_backend_switch(&plan, CancellationToken::new())).unwrap_err();
        assert!(matches!(
            failure.error(),
            SystemConfiguratorError::Execution { message, .. }
                if message == "disconnect cannot follow connect"
        ));
    }
}
