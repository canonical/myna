use std::path::Path;
use std::time::Duration;

use crate::adapters::snap::apply_plan::{self, PlanKind};
use crate::adapters::snap::install::STORE_ERROR_PREFIX;
use crate::adapters::snap::snapd_client::SnapdError;
use crate::command::{CancellationToken, CommandError, CommandRequest, CommandRunner};
use crate::domain::CommandResult;
use crate::ports::{SystemConfiguratorError, SystemConfiguratorFailure};

fn snapd_timeout_message(
    elapsed: Duration,
    context: crate::adapters::snap::snapd_client::SnapdTimeoutContext,
) -> String {
    format!(
        "{} timed out after {}",
        context.description(),
        crate::command::duration_text(elapsed)
    )
}

pub fn snapd_error_to_system_error(request: String, error: SnapdError) -> SystemConfiguratorError {
    match error {
        SnapdError::Cancelled => SystemConfiguratorError::Cancelled,
        SnapdError::AuthorizationDenied {
            status_code,
            message,
            ..
        } => SystemConfiguratorError::request_authorization_denied(request, status_code, message),
        SnapdError::Timeout { elapsed, context } => SystemConfiguratorError::request_execution(
            request,
            None,
            snapd_timeout_message(elapsed, context),
        ),
        SnapdError::ResponseTooLarge => SystemConfiguratorError::request_execution(
            request,
            None,
            "snapd response exceeded the client size limit",
        ),
        SnapdError::Transport { message } => SystemConfiguratorError::request_execution(
            request,
            None,
            format!("snapd transport error: {message}"),
        ),
        SnapdError::Protocol { message, .. } => SystemConfiguratorError::request_execution(
            request,
            None,
            format!("snapd protocol error: {message}"),
        ),
        SnapdError::Snapd {
            status_code,
            message,
            ..
        } => SystemConfiguratorError::request_execution(request, Some(status_code), message),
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
pub(super) async fn execute_plan(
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
        }) => Err(map_pkexec_nonzero(arguments, exit_status, &stdout, stderr)),
        Err(error) => Err(SystemConfiguratorFailure::new(
            Vec::new(),
            map_command_error("pkexec", &arguments, error),
        )),
    }
}

fn map_pkexec_nonzero(
    arguments: Vec<String>,
    exit_status: Option<i32>,
    stdout: &str,
    stderr: String,
) -> SystemConfiguratorFailure {
    // pkexec(1): 126 when the user dismissed the prompt, 127 when polkit
    // refused or the prompt could not be shown.
    if exit_status == Some(126) {
        return SystemConfiguratorFailure::new(Vec::new(), SystemConfiguratorError::Cancelled);
    }
    if exit_status == Some(127) && stderr.contains(PKEXEC_ENVIRONMENT_REFUSED) {
        let message = primary_detail(&stderr, stdout);
        return SystemConfiguratorFailure::new(
            Vec::new(),
            SystemConfiguratorError::execution("pkexec", arguments, exit_status, stderr, message),
        );
    }
    if exit_status == Some(127) {
        return SystemConfiguratorFailure::new(
            Vec::new(),
            SystemConfiguratorError::authorization_denied("pkexec", arguments, exit_status, stderr),
        );
    }
    match apply_plan::decode_results(stdout) {
        Ok(mut results) => match results.pop() {
            Some(failed) if failed.exit_status() != Some(0) => {
                SystemConfiguratorFailure::new(results, map_operation_failure(&failed))
            }
            _ => SystemConfiguratorFailure::new(
                results,
                SystemConfiguratorError::execution(
                    "pkexec",
                    arguments,
                    exit_status,
                    stderr,
                    "apply plan failed without reporting a failed operation",
                ),
            ),
        },
        Err(_) => SystemConfiguratorFailure::new(
            Vec::new(),
            SystemConfiguratorError::execution(
                "pkexec",
                arguments,
                exit_status,
                stderr.clone(),
                primary_detail(&stderr, stdout),
            ),
        ),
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

pub(super) fn map_command_error(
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
        CommandError::Spawn { message, .. } | CommandError::InvalidUtf8 { message, .. } => {
            SystemConfiguratorError::execution(
                executable,
                arguments.to_vec(),
                None,
                String::new(),
                message,
            )
        }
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
