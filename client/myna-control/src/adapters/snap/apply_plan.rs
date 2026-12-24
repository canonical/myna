//! The privileged half of a backend apply and of onboarding's set-up.
//!
//! Either is a short list of `snap` commands that must run as root. Running
//! each one through its own `pkexec` costs the user one authorization prompt
//! per command, because pkexec's polkit action carries no `keep`. Instead the
//! whole plan is serialized and handed to a single `pkexec myna-config
//! --apply-plan <json>` (or `--set-up <json>`) invocation; this module is
//! both the encoder the unprivileged UI uses and the executor that runs under
//! root.
//!
//! The executor trusts nothing about its input: a plan is accepted only when
//! every operation matches one of the exact shapes the UI can produce for its
//! kind. The polkit dialog shows the message of the kind's action in
//! `data/com.canonical.Myna.Config.policy` rather than the plan's argv.

use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};

use crate::adapters::snap::install::{INSTALL_FLAG, StoreError};
use crate::command::CommandRequest;
use crate::domain::CommandResult;

/// Command-line flag that runs a backend apply's plan.
pub const APPLY_PLAN_FLAG: &str = "--apply-plan";

/// Command-line flag that runs onboarding's set-up plan.
pub const SET_UP_FLAG: &str = "--set-up";

/// Which privileged plan the executor runs: each has its own polkit action,
/// so its own prompt message, and its own allowlist.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlanKind {
    /// A backend's settings: `modelctl` calls and a restart.
    Apply,
    /// snapd's `experimental.user-daemons` flag and installs of Myna's own
    /// snaps from the deb's channel.
    SetUp,
}

impl PlanKind {
    pub const fn flag(self) -> &'static str {
        match self {
            Self::Apply => APPLY_PLAN_FLAG,
            Self::SetUp => SET_UP_FLAG,
        }
    }
}

const ALLOWED_EXECUTABLE: &str = "snap";
const MODELCTL_TAIL: [&str; 2] = ["--assume-yes", "--no-restart"];

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct PlanOperation {
    executable: String,
    arguments: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct PlanResult {
    executable: String,
    arguments: Vec<String>,
    exit_status: Option<i32>,
    stdout: String,
    stderr: String,
}

impl From<PlanResult> for CommandResult {
    fn from(value: PlanResult) -> Self {
        CommandResult::new(
            value.executable,
            value.arguments,
            value.exit_status,
            value.stdout,
            value.stderr,
        )
    }
}

/// Exit status of the executor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlanExit {
    /// Every operation exited 0.
    Success,
    /// An operation failed; the results printed include it as the last entry.
    OperationFailed,
    /// The plan was rejected before anything ran; nothing was printed on stdout.
    InvalidPlan,
}

impl PlanExit {
    pub fn code(self) -> i32 {
        match self {
            PlanExit::Success => 0,
            PlanExit::OperationFailed => 1,
            PlanExit::InvalidPlan => 2,
        }
    }
}

/// Serialize a validated plan for the executor's argv.
pub fn encode_plan(kind: PlanKind, operations: &[CommandRequest]) -> Result<String, String> {
    let plan: Vec<PlanOperation> = operations
        .iter()
        .map(|request| PlanOperation {
            executable: request.executable().to_owned(),
            arguments: request.arguments().to_vec(),
        })
        .collect();
    validate_plan(kind, &plan)?;
    serde_json::to_string(&plan).map_err(|error| error.to_string())
}

/// Parse the executor's stdout back into per-operation results.
pub fn decode_results(stdout: &str) -> Result<Vec<CommandResult>, String> {
    let results: Vec<PlanResult> =
        serde_json::from_str(stdout).map_err(|error| error.to_string())?;
    Ok(results.into_iter().map(CommandResult::from).collect())
}

/// Executor entry point: validate, run each operation in order, stop at the
/// first failure, and print the results as JSON on stdout.
#[expect(
    clippy::print_stdout,
    clippy::print_stderr,
    reason = "pkexec executor protocol: JSON results on stdout, diagnostics and STORE_ERROR_PREFIX lines on stderr"
)]
pub fn run_plan(kind: PlanKind, json: &str) -> PlanExit {
    let plan: Vec<PlanOperation> = match serde_json::from_str(json) {
        Ok(plan) => plan,
        Err(error) => {
            eprintln!("myna-config: invalid apply plan: {error}");
            return PlanExit::InvalidPlan;
        }
    };
    if let Err(message) = validate_plan(kind, &plan) {
        eprintln!("myna-config: invalid apply plan: {message}");
        return PlanExit::InvalidPlan;
    }

    let mut results = Vec::with_capacity(plan.len());
    let mut exit = PlanExit::Success;
    for operation in plan {
        let result = run_operation(&operation, execute, || {
            std::thread::sleep(START_LIMIT_PAUSE);
        });
        let failed = result.exit_status != Some(0);
        results.push(result);
        if failed {
            exit = PlanExit::OperationFailed;
            break;
        }
    }
    match serde_json::to_string(&results) {
        Ok(json) => println!("{json}"),
        Err(error) => {
            eprintln!("myna-config: cannot serialize apply results: {error}");
            return PlanExit::InvalidPlan;
        }
    }
    exit
}

/// systemd refuses a start within its limit window (10 s) of a service's
/// crash loop, and a person who reaches the engine notice has just seen one.
/// snapd reports that as a failed `systemctl start` and nothing more (the
/// reason is only in the journal), so a restart whose start failed is tried
/// again a few seconds later, until the window has passed, instead of failing
/// a change that only had to wait. A service that really cannot start fails
/// after the same few seconds.
const START_LIMIT_RETRIES: usize = 8;
const START_LIMIT_PAUSE: std::time::Duration = std::time::Duration::from_secs(2);

fn start_failed(result: &PlanResult) -> bool {
    result.exit_status != Some(0) && result.stderr.contains("systemctl command [start ")
}

/// A Myna snap's install the store answered with an error that may not
/// recur runs once more. Each store error goes to stderr, which the caller
/// logs as evidence of the store's availability.
#[expect(
    clippy::print_stderr,
    reason = "emits STORE_ERROR_PREFIX lines parsed by system_configurator::log_store_errors"
)]
fn run_operation(
    operation: &PlanOperation,
    execute: impl Fn(&PlanOperation) -> PlanResult,
    pause: impl Fn(),
) -> PlanResult {
    let mut result = execute(operation);
    if matches!(
        operation
            .arguments
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>()[..],
        ["restart", _]
    ) {
        for _ in 0..START_LIMIT_RETRIES {
            if !start_failed(&result) {
                break;
            }
            pause();
            result = execute(operation);
        }
        return result;
    }
    let ["install", INSTALL_FLAG, snap] = operation
        .arguments
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()[..]
    else {
        return result;
    };
    let store_error = |result: &PlanResult| {
        (result.exit_status != Some(0))
            .then(|| StoreError::find(&result.stderr))
            .flatten()
    };
    let Some(error) = store_error(&result).filter(StoreError::transient) else {
        return result;
    };
    eprintln!("{}", error.evidence(snap, true));
    let result = execute(operation);
    if let Some(error) = store_error(&result) {
        eprintln!("{}", error.evidence(snap, false));
    }
    result
}

fn execute(operation: &PlanOperation) -> PlanResult {
    let output = Command::new(&operation.executable)
        .args(&operation.arguments)
        .stdin(Stdio::null())
        .output();
    match output {
        Ok(output) => PlanResult {
            executable: operation.executable.clone(),
            arguments: operation.arguments.clone(),
            exit_status: output.status.code(),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        },
        Err(error) => PlanResult {
            executable: operation.executable.clone(),
            arguments: operation.arguments.clone(),
            exit_status: None,
            stdout: String::new(),
            stderr: format!("cannot run {}: {error}", operation.executable),
        },
    }
}

/// Accept only the exact command shapes a plan of `kind` can contain.
pub fn validate_plan(kind: PlanKind, plan: &[PlanOperation]) -> Result<(), String> {
    if plan.is_empty() {
        return Err("plan has no operations".to_owned());
    }
    for operation in plan {
        if operation.executable != ALLOWED_EXECUTABLE {
            return Err(format!("unexpected executable {}", operation.executable));
        }
        let args: Vec<&str> = operation.arguments.iter().map(String::as_str).collect();
        match kind {
            PlanKind::Apply => validate_apply(&args),
            PlanKind::SetUp => validate_set_up(&args),
        }?;
    }
    Ok(())
}

/// The flag, installs of Myna, the known backends and the add-ons (text
/// model providers and voices) with their downloads, Myna's backend
/// plug connected to one of theirs, and a restart of the speaker
/// identification service: the prompt says it sets Myna up, so it touches
/// nothing else.
fn validate_set_up(args: &[&str]) -> Result<(), String> {
    use crate::addons::{is_addon, is_addon_component};
    let is_provider =
        |snap: &str| myna_core::language::ModelFamily::from_id(snap).is_some() || is_addon(snap);
    let is_mynas =
        |snap: &str| snap == crate::adapters::snap::install::MYNA_SNAP || is_provider(snap);
    match args {
        ["set", "system", "experimental.user-daemons=true"] => Ok(()),
        ["install", INSTALL_FLAG, snap] if is_mynas(snap) => Ok(()),
        ["install", INSTALL_FLAG, spec] if spec.contains('+') => match spec.split_once('+') {
            Some((snap, component))
                if is_addon_component(snap, component)
                    || crate::onboarding::is_model_component(snap, component) =>
            {
                Ok(())
            }
            _ => Err(format!("{spec} is not a download of Myna's")),
        },
        ["connect", "myna:backend", slot] => match slot.strip_suffix(":provider") {
            Some(snap) if is_provider(snap) => Ok(()),
            _ => Err(format!("{slot} is not a model's provider slot")),
        },
        ["install", INSTALL_FLAG, snap] => Err(format!("{snap} is not one of Myna's snaps")),
        // The speaker identification service, which gives up for good when
        // systemd's start limit trips.
        ["restart", snap] if *snap == crate::addons::DIARIZATION_SNAP => Ok(()),
        _ => Err(unexpected(args)),
    }
}

fn validate_apply(args: &[&str]) -> Result<(), String> {
    match args {
        ["restart", snap] => {
            if !is_snap_name(snap) {
                return Err(format!("invalid snap name {snap}"));
            }
            Ok(())
        }
        ["run", app, "set", rest @ ..] => {
            if !is_modelctl_app(app) {
                return Err(format!("invalid modelctl app {app}"));
            }
            let Some(assignments) = rest.strip_suffix(&MODELCTL_TAIL) else {
                return Err("modelctl set must end with --assume-yes --no-restart".to_owned());
            };
            if assignments.is_empty() {
                return Err("modelctl set has no assignments".to_owned());
            }
            for assignment in assignments {
                let Some((key, _)) = assignment.split_once('=') else {
                    return Err(format!("assignment {assignment} is not key=value"));
                };
                if !is_config_key(key) {
                    return Err(format!("invalid configuration key {key}"));
                }
            }
            Ok(())
        }
        ["run", app, "prune-cache"] => {
            if !is_modelctl_app(app) {
                return Err(format!("invalid modelctl app {app}"));
            }
            Ok(())
        }
        ["run", app, "use-model", model, tail @ ..] => {
            if !is_modelctl_app(app) {
                return Err(format!("invalid modelctl app {app}"));
            }
            if model.is_empty() || model.starts_with('-') {
                return Err(format!("invalid model {model}"));
            }
            if tail != MODELCTL_TAIL {
                return Err("use-model must end with --assume-yes --no-restart".to_owned());
            }
            Ok(())
        }
        ["run", app, "use-engine", engine, tail @ ..] => {
            if !is_modelctl_app(app) {
                return Err(format!("invalid modelctl app {app}"));
            }
            if engine.is_empty() || (engine.starts_with('-') && *engine != "--auto") {
                return Err(format!("invalid engine {engine}"));
            }
            if tail != MODELCTL_TAIL {
                return Err("use-engine must end with --assume-yes --no-restart".to_owned());
            }
            Ok(())
        }
        _ => Err(unexpected(args)),
    }
}

fn unexpected(args: &[&str]) -> String {
    format!(
        "unexpected operation: {ALLOWED_EXECUTABLE} {}",
        args.join(" ")
    )
}

fn is_snap_name(name: &str) -> bool {
    crate::adapters::snap::snapd_client::is_valid_snap_name(name)
}

fn is_modelctl_app(app: &str) -> bool {
    match app.split_once('.') {
        Some((snap, command)) => is_snap_name(snap) && is_snap_name(command),
        None => is_snap_name(app),
    }
}

fn is_config_key(key: &str) -> bool {
    !key.is_empty()
        && !key.starts_with('-')
        && key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
}

/// Test-only builder for the executor's stdout: one result per operation up
/// to and including `failed`, which exits 1 with the given stderr.
#[cfg(test)]
pub fn plan_output(operations: &[CommandRequest], failed: Option<(usize, &str)>) -> String {
    let mut results = Vec::new();
    for (index, operation) in operations.iter().enumerate() {
        let (exit_status, stderr) = match failed {
            Some((failed_index, stderr)) if failed_index == index => (1, stderr),
            _ => (0, ""),
        };
        results.push(PlanResult {
            executable: operation.executable().to_owned(),
            arguments: operation.arguments().to_vec(),
            exit_status: Some(exit_status),
            stdout: String::new(),
            stderr: stderr.to_owned(),
        });
        if exit_status != 0 {
            break;
        }
    }
    serde_json::to_string(&results).expect("plan results serialize")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn op(arguments: &[&str]) -> PlanOperation {
        PlanOperation {
            executable: "snap".to_owned(),
            arguments: arguments.iter().map(|value| (*value).to_owned()).collect(),
        }
    }

    const TIMEOUT: &str = "error: cannot perform the following tasks:\n- Fetch and check \
        assertions for snap \"myna\" (37) (cannot fetch assertion: got unexpected HTTP status \
        code 408 via GET to \"https://api.snapcraft.io/v2/x\")\n";

    fn ran(operation: &PlanOperation, exit_status: i32, stderr: &str) -> PlanResult {
        PlanResult {
            executable: operation.executable.clone(),
            arguments: operation.arguments.clone(),
            exit_status: Some(exit_status),
            stdout: String::new(),
            stderr: stderr.to_owned(),
        }
    }

    /// Each run of `operation`, the results given in turn.
    fn runs(results: &[(i32, &str)]) -> (usize, PlanResult) {
        let operation = op(&["install", INSTALL_FLAG, "myna"]);
        let count = std::cell::Cell::new(0);
        let result = run_operation(
            &operation,
            |operation| {
                let (exit_status, stderr) = results[count.get()];
                count.set(count.get() + 1);
                ran(operation, exit_status, stderr)
            },
            || {},
        );
        (count.get(), result)
    }

    #[test]
    fn an_install_the_store_timed_out_runs_once_more() {
        let (count, result) = runs(&[(1, TIMEOUT), (0, "")]);
        assert_eq!((count, result.exit_status), (2, Some(0)));
    }

    #[test]
    fn a_second_store_timeout_is_the_operation_failing() {
        let (count, result) = runs(&[(1, TIMEOUT), (1, TIMEOUT)]);
        assert_eq!((count, result.exit_status), (2, Some(1)));
    }

    #[test]
    fn other_failures_and_other_operations_run_once() {
        assert_eq!(runs(&[(1, "error: snap \"myna\" not found")]).0, 1);
        assert_eq!(runs(&[(1, &TIMEOUT.replace("408", "404"))]).0, 1);
        let count = std::cell::Cell::new(0);
        run_operation(
            &op(&["set", "system", "experimental.user-daemons=true"]),
            |operation| {
                count.set(count.get() + 1);
                ran(operation, 1, TIMEOUT)
            },
            || {},
        );
        assert_eq!(count.get(), 1);
    }

    const REFUSED: &str = "error: cannot perform the following tasks:\n- Run service command \
        \"restart\" for running services of snap \"myna-parakeet\" (systemctl command [start \
        snap.myna-parakeet.server.service] failed with exit status 1: stderr:\nJob for \
        snap.myna-parakeet.server.service failed because the control process exited with \
        error code.)\n";

    /// A restart refused `refusals` times, then accepted; the runs and pauses.
    fn restart_after(refusals: usize) -> (usize, usize, PlanResult) {
        let (runs, pauses) = (std::cell::Cell::new(0), std::cell::Cell::new(0));
        let result = run_operation(
            &op(&["restart", "myna-parakeet"]),
            |operation| {
                runs.set(runs.get() + 1);
                if runs.get() <= refusals {
                    ran(operation, 1, REFUSED)
                } else {
                    ran(operation, 0, "")
                }
            },
            || pauses.set(pauses.get() + 1),
        );
        (runs.get(), pauses.get(), result)
    }

    #[test]
    fn a_restart_whose_start_failed_waits_and_goes_through() {
        let (runs, pauses, result) = restart_after(3);
        assert_eq!((runs, pauses, result.exit_status), (4, 3, Some(0)));
    }

    #[test]
    fn a_restart_that_keeps_failing_to_start_is_the_change_failing() {
        let (runs, pauses, result) = restart_after(usize::MAX);
        assert_eq!(
            (runs, pauses, result.exit_status),
            (START_LIMIT_RETRIES + 1, START_LIMIT_RETRIES, Some(1))
        );
    }

    #[test]
    fn a_restart_that_failed_otherwise_is_not_retried() {
        let runs = std::cell::Cell::new(0);
        let result = run_operation(
            &op(&["restart", "myna-parakeet"]),
            |operation| {
                runs.set(runs.get() + 1);
                ran(
                    operation,
                    1,
                    "error: snap \"myna-parakeet\" is not installed",
                )
            },
            || panic!("no pause"),
        );
        assert_eq!((runs.get(), result.exit_status), (1, Some(1)));
    }

    #[test]
    fn accepts_every_shape_the_ui_produces() {
        let plan = vec![
            op(&[
                "run",
                "myna-whisper.whisper",
                "set",
                "streaming=false",
                r#"alpha=" spaced ; $(rm -rf /) ""#,
                "--assume-yes",
                "--no-restart",
            ]),
            op(&[
                "run",
                "myna-whisper.whisper",
                "use-model",
                "small",
                "--assume-yes",
                "--no-restart",
            ]),
            op(&[
                "run",
                "myna-whisper",
                "use-engine",
                "--auto",
                "--assume-yes",
                "--no-restart",
            ]),
            op(&["restart", "myna-whisper"]),
            op(&["run", "myna-whisper.whisper", "prune-cache"]),
        ];
        assert_eq!(validate_plan(PlanKind::Apply, &plan), Ok(()));
    }

    #[test]
    fn rejects_anything_outside_the_allowlist() {
        let rejected = [
            PlanOperation {
                executable: "sh".to_owned(),
                arguments: vec!["-c".to_owned(), "id".to_owned()],
            },
            op(&["set", "myna-whisper", "streaming=false"]),
            op(&["restart", "myna-whisper", "--reload"]),
            op(&["restart", "../etc"]),
            op(&[
                "run",
                "myna-whisper.whisper",
                "prune-cache",
                "--engine",
                "cpu",
            ]),
            op(&["run", "../etc", "prune-cache"]),
            op(&[
                "run",
                "myna-whisper.whisper",
                "set",
                "--assume-yes",
                "--no-restart",
            ]),
            op(&["run", "myna-whisper.whisper", "set", "streaming=false"]),
            op(&[
                "run",
                "myna-whisper.whisper",
                "set",
                "--verbose=1",
                "--assume-yes",
                "--no-restart",
            ]),
            op(&[
                "run",
                "myna-whisper.whisper",
                "set",
                "novalue",
                "--assume-yes",
                "--no-restart",
            ]),
            op(&[
                "run",
                "myna-whisper.whisper",
                "use-model",
                "--all",
                "--assume-yes",
                "--no-restart",
            ]),
            op(&[
                "run",
                "myna-whisper.whisper",
                "use-engine",
                "--list",
                "--assume-yes",
                "--no-restart",
            ]),
            op(&["run", "myna-whisper.whisper", "run", "--", "id"]),
            op(&[
                "run",
                "Bad Name",
                "use-model",
                "x",
                "--assume-yes",
                "--no-restart",
            ]),
        ];
        for operation in rejected {
            assert!(
                validate_plan(PlanKind::Apply, std::slice::from_ref(&operation)).is_err(),
                "{operation:?}"
            );
        }
        assert!(validate_plan(PlanKind::Apply, &[]).is_err());
    }

    #[test]
    fn set_up_touches_only_the_flag_and_mynas_snaps() {
        let plan = vec![
            op(&["set", "system", "experimental.user-daemons=true"]),
            op(&["install", INSTALL_FLAG, "myna"]),
            op(&["install", INSTALL_FLAG, "myna-parakeet"]),
            op(&["install", INSTALL_FLAG, "myna-whisper"]),
            op(&["install", INSTALL_FLAG, "myna-funasr"]),
            op(&["connect", "myna:backend", "myna-parakeet:provider"]),
            op(&["connect", "myna:backend", "myna-whisper:provider"]),
            op(&["connect", "myna:backend", "myna-funasr:provider"]),
            op(&["install", INSTALL_FLAG, "myna-translation"]),
            op(&["install", INSTALL_FLAG, "myna-text+model-disfluency-en"]),
            op(&["connect", "myna:backend", "myna-translation:provider"]),
            op(&["install", INSTALL_FLAG, "myna-piper"]),
            op(&["install", INSTALL_FLAG, "myna-nemotron+model-nemotron-3-5"]),
            op(&["install", INSTALL_FLAG, "myna-piper+voice-en-us-norman"]),
            op(&["connect", "myna:backend", "myna-piper:provider"]),
        ];
        assert_eq!(validate_plan(PlanKind::SetUp, &plan), Ok(()));

        let rejected = [
            op(&["install", INSTALL_FLAG, "firefox"]),
            op(&["install", "myna"]),
            op(&["install", INSTALL_FLAG, "--dangerous", "myna"]),
            op(&["install", INSTALL_FLAG, "myna", "myna-parakeet"]),
            op(&["set", "system", "experimental.user-daemons=false"]),
            op(&["set", "system", "proxy.http=http://evil"]),
            op(&["restart", "myna-whisper"]),
            op(&["connect", "myna:backend", "myna:provider"]),
            op(&["connect", "myna:backend", "gemma4:provider"]),
            op(&["connect", "myna:backend", "myna-parakeet:other"]),
            op(&["connect", "myna:pipewire", "myna-parakeet:provider"]),
            op(&["disconnect", "myna:backend", "myna-parakeet:provider"]),
            op(&["install", INSTALL_FLAG, "myna-parakeet+model-x"]),
            op(&["install", INSTALL_FLAG, "myna-nemotron+model-arbitrary"]),
            op(&["install", INSTALL_FLAG, "myna-whisper+model-nemotron-3-5"]),
            op(&["install", INSTALL_FLAG, "myna-text+../x"]),
            op(&["install", INSTALL_FLAG, "myna-text+gpu"]),
            op(&["install", INSTALL_FLAG, "gemma4+model-x"]),
            op(&["install", INSTALL_FLAG, "myna-piper+model-x"]),
            op(&["install", INSTALL_FLAG, "myna-piper+voice-../x"]),
            op(&["install", INSTALL_FLAG, "myna-text+voice-en-us-norman"]),
        ];
        for operation in rejected {
            assert!(
                validate_plan(PlanKind::SetUp, std::slice::from_ref(&operation)).is_err(),
                "{operation:?}"
            );
        }
        // Neither kind accepts the other's operations.
        assert!(validate_plan(PlanKind::Apply, &plan[..1]).is_err());
        assert!(validate_plan(PlanKind::Apply, &plan[1..2]).is_err());
    }

    /// The deb decides the channel. A set-up that could name another would
    /// let anyone who reaches the executor point root's snapd at it.
    #[test]
    fn set_up_installs_from_the_deb_s_channel_and_no_other() {
        let channel = crate::adapters::snap::install::INSTALL_CHANNEL;
        assert_eq!(INSTALL_FLAG, format!("--channel={channel}"));
        let snaps = ["myna", "myna-parakeet", "myna-text+model-disfluency-en"];
        for snap in snaps {
            let operation = op(&["install", INSTALL_FLAG, snap]);
            assert_eq!(
                validate_plan(PlanKind::SetUp, std::slice::from_ref(&operation)),
                Ok(()),
                "{operation:?}"
            );
        }

        let other_channels = [
            "latest/stable",
            "latest/candidate",
            "latest/beta",
            "latest/edge",
            "latest/edge/main",
            "latest/edge/evil",
            "edge",
            "edge/main",
            "stable",
            "",
        ]
        .into_iter()
        .filter(|other| *other != channel)
        .map(|other| format!("--channel={other}"));
        let flags = other_channels.chain(
            [
                "--edge",
                "--beta",
                "--candidate",
                "--stable",
                "--channel",
                "--dangerous",
                "--classic",
                "--devmode",
            ]
            .map(str::to_owned),
        );
        let mut rejected: Vec<Vec<String>> = Vec::new();
        for flag in flags.chain([format!("{INSTALL_FLAG}x"), format!("{INSTALL_FLAG}/x")]) {
            for snap in snaps {
                rejected.push(vec!["install".into(), flag.clone(), snap.into()]);
            }
        }
        for snap in snaps {
            let split = ["install", "--channel", channel, snap];
            let extra = ["install", INSTALL_FLAG, "--edge", snap];
            let twice = ["install", INSTALL_FLAG, INSTALL_FLAG, snap];
            let after = ["install", snap, INSTALL_FLAG];
            let refresh = ["refresh", INSTALL_FLAG, snap];
            for words in [&split[..], &extra, &twice, &after, &refresh] {
                rejected.push(words.iter().map(|word| (*word).to_owned()).collect());
            }
        }
        for arguments in rejected {
            let operation = PlanOperation {
                executable: "snap".to_owned(),
                arguments,
            };
            assert!(
                validate_plan(PlanKind::SetUp, std::slice::from_ref(&operation)).is_err(),
                "{operation:?}"
            );
        }
    }

    #[test]
    fn plan_round_trips_through_json() {
        let operations = vec![
            CommandRequest::new(
                "snap".to_owned(),
                [
                    "run",
                    "myna-whisper.whisper",
                    "set",
                    "streaming=false",
                    "--assume-yes",
                    "--no-restart",
                ]
                .map(str::to_owned)
                .to_vec(),
            ),
            CommandRequest::new(
                "snap".to_owned(),
                ["restart", "myna-whisper"].map(str::to_owned).to_vec(),
            ),
        ];
        let json = encode_plan(PlanKind::Apply, &operations).unwrap();
        let decoded: Vec<PlanOperation> = serde_json::from_str(&json).unwrap();
        assert_eq!(
            decoded,
            vec![
                op(&[
                    "run",
                    "myna-whisper.whisper",
                    "set",
                    "streaming=false",
                    "--assume-yes",
                    "--no-restart"
                ]),
                op(&["restart", "myna-whisper"]),
            ]
        );
        assert!(
            encode_plan(
                PlanKind::Apply,
                &[CommandRequest::new("pkexec".to_owned(), vec![])]
            )
            .is_err()
        );
    }

    #[test]
    fn results_decode_into_command_results() {
        let results = decode_results(
            r#"[{"executable":"snap","arguments":["restart","myna-whisper"],"exit_status":0,"stdout":"","stderr":""}]"#,
        )
        .unwrap();
        assert_eq!(
            results,
            vec![CommandResult::new(
                "snap",
                ["restart", "myna-whisper"].map(str::to_owned).to_vec(),
                Some(0),
                "",
                ""
            )]
        );
        assert!(decode_results("not json").is_err());
    }

    /// The policy's action for `kind`, from its `<action` to its `</action>`.
    fn policy_action(kind: PlanKind) -> &'static str {
        let policy = include_str!("../../../../myna-config/data/com.canonical.Myna.Config.policy");
        let argv1 = format!(
            r#"<annotate key="org.freedesktop.policykit.exec.argv1">{}</annotate>"#,
            kind.flag()
        );
        let end = policy.find(&argv1).expect("an action for the flag");
        let start = policy
            .get(..end)
            .and_then(|head| head.rfind("<action "))
            .expect("its opening");
        policy.get(start..end).expect("action slice")
    }

    #[test]
    fn each_plan_kind_has_its_own_polkit_action() {
        assert!(policy_action(PlanKind::Apply).contains("change speech-to-text model settings"));
        assert!(policy_action(PlanKind::SetUp).contains("set up Myna"));
    }

    #[test]
    fn only_the_active_session_keeps_its_authorization() {
        for kind in [PlanKind::Apply, PlanKind::SetUp] {
            let action = policy_action(kind);
            for default in [
                "<allow_any>auth_admin</allow_any>",
                "<allow_inactive>auth_admin</allow_inactive>",
                "<allow_active>auth_admin_keep</allow_active>",
            ] {
                assert!(action.contains(default), "{kind:?}: {default} missing");
            }
        }
    }
}
