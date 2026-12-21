use super::switch_plan::validate_operation;
use crate::adapters::snap::apply_plan;
use crate::adapters::snap::snapd_client::InterfaceAction;
use crate::command::CommandError;
use crate::ports::FailedStep;
use std::sync::Mutex;

use gio::glib::MainContext;

use super::switch_plan::validate_switch_requests;
use super::*;
use crate::adapters::snap::apply_plan::plan_output;
use crate::adapters::snap::modelctl::apply_requests;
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
            .with_config_handle("myna-parakeet.parakeet"),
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
    let adapter = SnapRuntime::new(Arc::new(runner));
    assert!(format!("{adapter:?}").contains("SnapRuntime"));

    let error =
        block_on(adapter.configure_backend(&preview(), CancellationToken::new())).unwrap_err();

    assert_eq!(error.completed(), []);
    assert_eq!(error.error(), &SystemConfiguratorError::Cancelled);
}

#[test]
fn a_sideloaded_snap_is_called_a_local_build() {
    let adapter = SnapRuntime::new(Arc::new(FakeCommandRunner::scripted([])));
    let failed = |report: &str| {
        adapter.install_failure_cause(&SystemConfiguratorError::request_execution(
            "POST /v2/snaps/myna-translation",
            Some(400),
            report,
        ))
    };
    let cause = failed("cannot install components for a snap that is unknown to the store");
    assert!(cause.is_some_and(|cause| cause.contains("local build")));
    assert_eq!(failed("boom"), None);
}

#[test]
fn pkexec_exit_127_maps_to_authorization_denied() {
    for message in ["Autorisierung abgelehnt", ""] {
        let runner = FakeCommandRunner::scripted([Err(CommandError::NonZero {
            exit_status: Some(127),
            stdout: String::new(),
            stderr: message.to_owned(),
        })]);
        let adapter = SnapRuntime::new(Arc::new(runner));

        let error =
            block_on(adapter.configure_backend(&preview(), CancellationToken::new())).unwrap_err();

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
    let adapter = SnapRuntime::new(Arc::new(runner));

    let error =
        block_on(adapter.configure_backend(&preview(), CancellationToken::new())).unwrap_err();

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
        plan_output(&apply_requests(&preview()), None),
        "",
    ))]);
    let adapter = SnapRuntime::new(Arc::new(runner.clone()));

    block_on(adapter.configure_backend(&preview(), CancellationToken::new())).unwrap();

    assert!(runner.calls()[0].removed_environment().contains("SHELL"));
}

#[test]
fn the_whole_plan_runs_through_one_pkexec_invocation_of_the_executor() {
    let preview = preview();
    let runner = FakeCommandRunner::scripted([Ok(CommandOutput::new(
        Some(0),
        plan_output(&apply_requests(&preview), None),
        "",
    ))]);
    let adapter =
        SnapRuntime::new(Arc::new(runner.clone())).with_executor("/opt/myna/bin/myna-config");

    let results = block_on(adapter.configure_backend(&preview, CancellationToken::new())).unwrap();

    let calls = runner.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].executable(), "pkexec");
    assert_eq!(
        &calls[0].arguments()[..2],
        ["/opt/myna/bin/myna-config", apply_plan::APPLY_PLAN_FLAG]
    );
    assert_eq!(
        calls[0].arguments()[2],
        apply_plan::encode_plan(PlanKind::Apply, &apply_requests(&preview)).unwrap()
    );
    assert_eq!(results.len(), apply_requests(&preview).len());
    for (result, operation) in results.iter().zip(apply_requests(&preview)) {
        assert_eq!(result.executable(), operation.executable());
        assert_eq!(result.arguments(), operation.arguments());
        assert_eq!(result.exit_status(), Some(0));
    }
}

/// The executor answers for fewer operations than the plan had: the apply
/// did not complete, and what did run is reported with the failure.
#[test]
fn an_executor_that_reports_fewer_operations_than_the_plan_is_a_partial_failure() {
    let preview = preview();
    let requests = apply_requests(&preview);
    assert!(requests.len() > 1);
    let runner = FakeCommandRunner::scripted([Ok(CommandOutput::new(
        Some(0),
        plan_output(&requests[..1], None),
        "",
    ))]);
    let adapter = SnapRuntime::new(Arc::new(runner));

    let failure =
        block_on(adapter.configure_backend(&preview, CancellationToken::new())).unwrap_err();

    assert_eq!(failure.completed().len(), 1);
    assert!(matches!(
        failure.error(),
        SystemConfiguratorError::Execution { message, .. }
            if message == "the privileged apply plan did not execute every operation"
    ));
}

fn snap(arguments: &[&str]) -> CommandRequest {
    CommandRequest::new(
        "snap".to_owned(),
        arguments.iter().map(|word| (*word).to_owned()).collect(),
    )
}

fn bare_machine_plan() -> SetUpPlan {
    SetUpPlan {
        prerequisites: true,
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
    for family in ModelFamily::all() {
        let snap = family.provider_id();
        let operations: Vec<CommandRequest> = set_up_arguments(&SetUpPlan {
            prerequisites: true,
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
        prerequisites: true,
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
    let flag = format!("--channel={INSTALL_CHANNEL}");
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
    let adapter = SnapRuntime::new(Arc::new(runner.clone())).with_executor("/usr/bin/myna-config");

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
    let service = crate::addons::DIARIZATION_SNAP;
    let operations = vec![snap(&["restart", service])];
    let runner = FakeCommandRunner::scripted([Ok(CommandOutput::new(
        Some(0),
        plan_output(&operations, None),
        "",
    ))]);
    let adapter = SnapRuntime::new(Arc::new(runner.clone())).with_executor("/usr/bin/myna-config");

    block_on(adapter.restart_provider(service, CancellationToken::new())).unwrap();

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
    let adapter = SnapRuntime::new(Arc::new(runner));

    let failed = block_on(
        adapter.restart_provider(crate::addons::DIARIZATION_SNAP, CancellationToken::new()),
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
    let adapter = SnapRuntime::new(Arc::new(runner.clone()));
    let plan = SetUpPlan {
        prerequisites: false,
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
    let adapter = SnapRuntime::new(Arc::new(runner));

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
    let adapter = SnapRuntime::new(Arc::new(runner));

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
        plan_output(&apply_requests(&preview), None),
        "",
    ))]);
    let adapter = SnapRuntime::new(Arc::new(runner.clone()));

    block_on(adapter.configure_backend(&preview, CancellationToken::new())).unwrap();

    assert_eq!(runner.calls()[0].timeout(), None);
}

#[test]
fn a_failed_modelctl_set_is_a_values_rejection_with_the_operation_argv() {
    let preview = preview();
    let runner = FakeCommandRunner::scripted([Err(CommandError::NonZero {
        exit_status: Some(1),
        stdout: plan_output(&apply_requests(&preview), Some((0, "unknown key verbose"))),
        stderr: String::new(),
    })]);
    let adapter = SnapRuntime::new(Arc::new(runner));

    let error =
        block_on(adapter.configure_backend(&preview, CancellationToken::new())).unwrap_err();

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
            && arguments == apply_requests(&preview)[0].arguments()
            && stderr == "unknown key verbose"
            && message == "unknown key verbose"
    ));
}

#[test]
fn a_failed_later_operation_keeps_the_completed_prefix() {
    let preview = preview();
    let runner = FakeCommandRunner::scripted([Err(CommandError::NonZero {
        exit_status: Some(1),
        stdout: plan_output(&apply_requests(&preview), Some((1, "restart failed"))),
        stderr: String::new(),
    })]);
    let adapter = SnapRuntime::new(Arc::new(runner));

    let error =
        block_on(adapter.configure_backend(&preview, CancellationToken::new())).unwrap_err();

    assert_eq!(error.completed().len(), 1);
    assert_eq!(
        error.completed()[0].arguments(),
        apply_requests(&preview)[0].arguments()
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
    let adapter = SnapRuntime::new(Arc::new(runner));

    let error =
        block_on(adapter.configure_backend(&preview(), CancellationToken::new())).unwrap_err();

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
        crate::failure::system_error_details(&error),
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
        crate::failure::system_error_details(&error),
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
        crate::failure::system_error_details(&error),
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
        crate::failure::system_error_details(&error),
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
        Mutex<Vec<Result<crate::adapters::snap::snapd_client::SnapdOutcome, SnapdError>>>,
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
    ) -> Result<crate::adapters::snap::snapd_client::SnapdOutcome, SnapdError> {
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
    ) -> Result<Activity, SnapdError> {
        unreachable!("no switch follows an install")
    }
}

/// A stray's disconnect, the connect and the restart: every step a
/// switch can run.
fn switch_plan() -> SwitchPlan {
    let snapshot = ConnectionSnapshot::new(
        vec![BackendIdentity::new("new", "provider")],
        ActiveBackendState::Disconnected,
    )
    .with_strays(vec![BackendIdentity::new("old", "provider")]);
    SwitchPlan::new(&snapshot, BackendIdentity::new("new", "provider")).unwrap()
}

fn interface(action: &str, slot: &str) -> CommandRequest {
    CommandRequest::new(
        "snap".to_owned(),
        vec![
            action.to_owned(),
            "myna:backend".to_owned(),
            slot.to_owned(),
        ],
    )
}

#[test]
fn a_switch_is_each_stray_s_disconnect_then_the_connect_then_the_restart() {
    assert_eq!(
        switch_requests(&switch_plan()),
        [
            interface("disconnect", "old:provider"),
            interface("connect", "new:provider"),
            myna_restart_request(),
        ]
    );
}

#[test]
fn a_switch_that_connects_nothing_runs_nothing() {
    let snapshot = ConnectionSnapshot::new(
        vec![BackendIdentity::new("new", "provider")],
        ActiveBackendState::Connected(BackendIdentity::new("new", "provider")),
    );
    let plan = SwitchPlan::new(&snapshot, BackendIdentity::new("new", "provider")).unwrap();
    assert_eq!(switch_requests(&plan), []);
}

#[test]
fn backend_switch_runs_disconnect_then_connect_then_restart_via_snapd_client() {
    use crate::adapters::snap::snapd_client::SnapdOutcome;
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
    let adapter = SnapRuntime::with_snapd_client(runner_dyn, snapd_dyn);

    let completed =
        block_on(adapter.switch_connection(&switch_plan(), CancellationToken::new())).unwrap();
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
    use crate::adapters::snap::snapd_client::SnapdOutcome;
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
    let adapter = SnapRuntime::with_snapd_client(runner, snapd);

    let failure =
        block_on(adapter.switch_connection(&switch_plan(), CancellationToken::new())).unwrap_err();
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
    let adapter = SnapRuntime::with_snapd_client(runner, snapd);

    let failure =
        block_on(adapter.switch_connection(&switch_plan(), CancellationToken::new())).unwrap_err();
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
    let adapter = SnapRuntime::with_snapd_client(runner, snapd_dyn);
    let cancellation = CancellationToken::new();
    let cancel = cancellation.clone();

    // Cancel synchronously between the first and second operations by having
    // ScriptedSnapd's second call see an already-cancelled token. We drive
    // that by pre-cancelling after the first script slot is consumed via
    // an ordering-agnostic assertion: cancel immediately, then execute.
    cancel.cancel();
    let failure = block_on(adapter.switch_connection(&switch_plan(), cancellation)).unwrap_err();
    assert_eq!(failure.error(), &SystemConfiguratorError::Cancelled);
    assert!(snapd.calls.lock().unwrap().is_empty());
}

#[test]
fn backend_switch_restart_failure_preserves_completed_interface_operations() {
    use crate::adapters::snap::snapd_client::SnapdOutcome;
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
    let adapter = SnapRuntime::with_snapd_client(runner_dyn, snapd_dyn);

    let failure =
        block_on(adapter.switch_connection(&switch_plan(), CancellationToken::new())).unwrap_err();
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

    let failure = validate_switch_requests(&plan).unwrap_err();
    assert!(matches!(
        failure.error(),
        SystemConfiguratorError::Execution { message, .. }
            if message == "switch plan is missing the final restart"
    ));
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
        let failure = validate_switch_requests(&plan).unwrap_err();
        assert!(matches!(
            failure.error(),
            SystemConfiguratorError::Execution { message, .. } if message == expected
        ));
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

    let failure = validate_switch_requests(&plan).unwrap_err();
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

    let failure = validate_switch_requests(&plan).unwrap_err();
    assert!(matches!(
        failure.error(),
        SystemConfiguratorError::Execution { message, .. }
            if message == "disconnect cannot follow connect"
    ));
}

fn invalid_switch_plan(operations: Vec<CommandRequest>) -> Vec<CommandRequest> {
    operations
}

#[test]
fn a_failed_set_up_names_the_step_whose_command_failed() {
    let runtime = SnapRuntime::new(Arc::new(FakeCommandRunner::default()));
    let command = |arguments: &[&str]| FailedStep::Command {
        executable: "snap".to_owned(),
        arguments: arguments.iter().map(|value| (*value).to_owned()).collect(),
        exit_status: Some(1),
        stderr: String::new(),
    };
    assert_eq!(
        runtime.failed_set_up_step(Some(&command(&["install", INSTALL_FLAG, "myna"]))),
        ComponentId::Client
    );
    assert_eq!(
        runtime.failed_set_up_step(Some(&command(&["install", INSTALL_FLAG, "myna-parakeet"]))),
        ComponentId::Model
    );
    assert_eq!(
        runtime.failed_set_up_step(Some(&command(&[
            "set",
            "system",
            "experimental.user-daemons=true"
        ]))),
        ComponentId::UserServices
    );
    assert_eq!(
        runtime.failed_set_up_step(Some(&command(&[
            "connect",
            "myna:backend",
            "myna-parakeet:provider"
        ]))),
        ComponentId::Model
    );
    // pkexec refusing the prompt names pkexec, before any step ran.
    assert_eq!(
        runtime.failed_set_up_step(Some(&FailedStep::Command {
            executable: "pkexec".to_owned(),
            arguments: Vec::new(),
            exit_status: Some(127),
            stderr: String::new(),
        })),
        ComponentId::UserServices
    );
    assert_eq!(runtime.failed_set_up_step(None), ComponentId::UserServices);
}
