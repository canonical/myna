//! Tests that drive the snap adapter's modelctl and snap commands.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::Arc;

use async_trait::async_trait;

use super::*;
use crate::adapters::snap::apply_plan::plan_output;
use crate::adapters::snap::modelctl::apply_requests;
use crate::adapters::snap::modelctl::{
    parse_engine_options, parse_model_options, parse_modelctl_config,
};
use crate::adapters::snap::system_configurator::SnapRuntime;
use crate::backend_controller::BackendController;
use crate::command::{CommandError, CommandOutput, FakeCommandRunner};

const STATUS: &str = include_str!("../../tests/fixtures/snap-status.json");
const MODELS: &str = include_str!("../../tests/fixtures/snap-list-models.json");
const ENGINES: &str = include_str!("../../tests/fixtures/snap-list-engines.json");

fn block_on<T>(future: impl Future<Output = T>) -> T {
    gio::glib::MainContext::new().block_on(future)
}

#[expect(
    clippy::unnecessary_wraps,
    reason = "test helper builds Result values for FakeCommandRunner scripts"
)]
fn ok(stdout: &str) -> Result<CommandOutput, CommandError> {
    Ok(CommandOutput::new(Some(0), stdout, ""))
}

fn successful_results(preview: &ApplyPreview) -> Vec<CommandResult> {
    apply_requests(preview)
        .iter()
        .map(|operation| {
            CommandResult::new(
                operation.executable(),
                operation.arguments().to_vec(),
                Some(0),
                "",
                "",
            )
        })
        .collect()
}

fn backend() -> BackendIdentity {
    BackendIdentity::new("myna-parakeet", "provider").with_config_handle("myna-parakeet.modelctl")
}

fn modelctl_set(assignments: &[&str]) -> Vec<&'static str> {
    let mut argv = vec!["run", "myna-parakeet.modelctl", "set"];
    argv.extend(
        assignments
            .iter()
            .map(|value| -> &'static str { Box::leak(value.to_string().into_boxed_str()) }),
    );
    argv.extend(["--assume-yes", "--no-restart"]);
    argv
}

fn page_with_snapshot(snapshot: BackendSnapshot) -> BackendPage {
    let controller = BackendController::detached();
    let request = controller.begin_discovery();
    controller.complete_discovery(
        request,
        Ok(crate::domain::ConnectionSnapshot::new(
            vec![BackendIdentity::new("myna-parakeet", "provider")],
            crate::domain::ActiveBackendState::Connected(BackendIdentity::new(
                "myna-parakeet",
                "provider",
            )),
        )),
    );
    let request = controller.begin_snapshot("myna-parakeet").unwrap();
    controller.complete_snapshot(request, snapshot);
    controller.page("myna-parakeet").unwrap()
}

fn snapshot_with_configuration(config: &str) -> BackendSnapshot {
    let mut snapshot = BackendSnapshot::empty(backend());
    snapshot.set_backend_configuration(parse_modelctl_config(config).unwrap());
    snapshot.set_status(crate::adapters::snap::modelctl::parse_status(STATUS).unwrap());
    snapshot.set_models(parse_model_options(MODELS).unwrap());
    snapshot.set_engines(parse_engine_options(ENGINES).unwrap());
    snapshot
}

type ConfiguratorOutcome = Result<Vec<CommandResult>, SystemConfiguratorError>;

#[derive(Clone)]
struct FakeConfigurator {
    calls: Rc<RefCell<Vec<ApplyPreview>>>,
    outcomes: Rc<RefCell<VecDeque<ConfiguratorOutcome>>>,
    /// How many more reads still find a refresh of the backend running.
    refreshing: Rc<std::cell::Cell<usize>>,
    configured_while_refreshing: Rc<std::cell::Cell<bool>>,
}

impl FakeConfigurator {
    fn scripted(outcomes: impl IntoIterator<Item = ConfiguratorOutcome>) -> Self {
        Self {
            calls: Rc::new(RefCell::new(Vec::new())),
            outcomes: Rc::new(RefCell::new(outcomes.into_iter().collect())),
            refreshing: Rc::new(std::cell::Cell::new(0)),
            configured_while_refreshing: Rc::new(std::cell::Cell::new(false)),
        }
    }

    fn refreshing_for(self, reads: usize) -> Self {
        self.refreshing.set(reads);
        self
    }

    fn call_count(&self) -> usize {
        self.calls.borrow().len()
    }
}

#[async_trait(?Send)]
impl PackageRuntime for FakeConfigurator {
    fn kind(&self) -> crate::runtime::RuntimeKind {
        crate::runtime::RuntimeKind::Snap
    }

    fn capabilities(&self) -> crate::runtime::RuntimeCapabilities {
        crate::runtime::RuntimeCapabilities::ALL
    }

    async fn set_up(
        &self,
        _plan: &crate::runtime::SetUpPlan,
        _cancellation: CancellationToken,
    ) -> Result<(), SystemConfiguratorError> {
        unreachable!("the settings window never sets up")
    }

    async fn install_provider(
        &self,
        _provider: &str,
        _cancellation: CancellationToken,
    ) -> Result<Option<String>, SystemConfiguratorError> {
        unreachable!("the settings window never installs a snap")
    }

    async fn activity(
        &self,
        _change_id: &str,
        _cancellation: CancellationToken,
    ) -> Result<crate::activity::Activity, String> {
        unreachable!("the settings window never follows an install")
    }

    async fn restart_daemon(
        &self,
        _cancellation: CancellationToken,
    ) -> Result<(), SystemConfiguratorError> {
        unreachable!("an apply never restarts Myna")
    }

    async fn switch_connection(
        &self,
        _plan: &crate::active_backend::SwitchPlan,
        _cancellation: CancellationToken,
    ) -> Result<Vec<CommandResult>, crate::ports::SystemConfiguratorFailure> {
        unreachable!("an apply never switches backends")
    }

    async fn activity_in_progress(
        &self,
        _cancellation: CancellationToken,
    ) -> Result<Vec<crate::activity::Activity>, String> {
        let left = self.refreshing.get();
        if left == 0 {
            return Ok(Vec::new());
        }
        self.refreshing.set(left - 1);
        Ok(vec![crate::activity::Activity {
            summary: "Auto-refresh snap \"myna-parakeet\"".into(),
            mentions: vec!["myna-parakeet".into()],
            ..Default::default()
        }])
    }

    async fn configure_backend(
        &self,
        preview: &ApplyPreview,
        _cancellation: CancellationToken,
    ) -> Result<Vec<CommandResult>, crate::ports::SystemConfiguratorFailure> {
        self.configured_while_refreshing
            .set(self.refreshing.get() > 0);
        self.calls.borrow_mut().push(preview.clone());
        self.outcomes
            .borrow_mut()
            .pop_front()
            .unwrap()
            .map_err(|error| crate::ports::SystemConfiguratorFailure::new(Vec::new(), error))
    }
}

#[derive(Clone)]
struct FakeRepository {
    snapshots: Rc<RefCell<VecDeque<BackendSnapshot>>>,
}

#[async_trait(?Send)]
impl BackendRepository for FakeRepository {
    async fn discover(
        &self,
        _cancellation: CancellationToken,
    ) -> Result<crate::domain::ConnectionSnapshot, crate::domain::BackendSurfaceError> {
        unreachable!()
    }

    async fn read_snapshot(
        &self,
        _backend: &BackendIdentity,
        _cancellation: CancellationToken,
    ) -> BackendSnapshot {
        self.snapshots.borrow_mut().pop_front().unwrap()
    }

    async fn refresh(
        &self,
        _cancellation: CancellationToken,
    ) -> Result<crate::domain::ConnectionSnapshot, crate::domain::BackendSurfaceError> {
        unreachable!()
    }
}

struct CancelOnReadRepository {
    snapshot: BackendSnapshot,
}

#[async_trait(?Send)]
impl BackendRepository for CancelOnReadRepository {
    async fn discover(
        &self,
        _cancellation: CancellationToken,
    ) -> Result<crate::domain::ConnectionSnapshot, crate::domain::BackendSurfaceError> {
        unreachable!()
    }

    async fn read_snapshot(
        &self,
        _backend: &BackendIdentity,
        cancellation: CancellationToken,
    ) -> BackendSnapshot {
        cancellation.cancel();
        self.snapshot.clone()
    }

    async fn refresh(
        &self,
        _cancellation: CancellationToken,
    ) -> Result<crate::domain::ConnectionSnapshot, crate::domain::BackendSurfaceError> {
        unreachable!()
    }
}

#[test]
fn no_op_apply_is_rejected_before_authorization() {
    let page = page_with_snapshot(snapshot_with_configuration(
        "sleep-idle-seconds: 30\nverbose: false\n",
    ));

    for (key, value) in [
        ("sleep-idle-seconds", ConfigValue::Integer(30)),
        ("no-such-setting", ConfigValue::Integer(1)),
    ] {
        let error = prepare_change(&page, key, value).unwrap_err();
        assert!(matches!(error, PrepareApplyError::NoChanges), "{key}");
    }
}

#[test]
fn changing_the_idle_timeout_restarts_the_backend() {
    let page = page_with_snapshot(snapshot_with_configuration("sleep-idle-seconds: 30\n"));

    let preview = prepare_change(&page, "sleep-idle-seconds", ConfigValue::Integer(60)).unwrap();

    let requests = apply_requests(&preview);
    let operations: Vec<Vec<&str>> = requests
        .iter()
        .map(|operation| operation.arguments().iter().map(String::as_str).collect())
        .collect();
    assert_eq!(
        operations,
        [
            modelctl_set(&["sleep-idle-seconds=60"]),
            vec!["restart", "myna-parakeet"],
        ]
    );
}

#[test]
fn preview_serializes_mixed_types_with_stable_safe_single_batch_argv() {
    let preview = ApplyPreview::new(
        BackendIdentity::new("myna-whisper", "provider").with_config_handle("myna-whisper.whisper"),
        vec![
            StagedChange::new(
                "zeta",
                ConfigValue::Boolean(false),
                ConfigValue::Boolean(true),
            )
            .unwrap(),
            StagedChange::new(
                "alpha",
                ConfigValue::Text("old".into()),
                ConfigValue::Text(" spaced ; $(rm -rf /) ".into()),
            )
            .unwrap(),
            StagedChange::new("ratio", ConfigValue::Number(0.25), ConfigValue::Number(0.5))
                .unwrap(),
        ],
    )
    .unwrap();

    assert_eq!(apply_requests(&preview)[0].executable(), "snap");
    assert_eq!(
        apply_requests(&preview)[0].arguments(),
        &[
            "run".to_owned(),
            "myna-whisper.whisper".to_owned(),
            "set".to_owned(),
            r#"alpha=" spaced ; $(rm -rf /) ""#.to_owned(),
            "ratio=0.5".to_owned(),
            "zeta=true".to_owned(),
            "--assume-yes".to_owned(),
            "--no-restart".to_owned(),
        ]
    );
    assert_eq!(
        apply_requests(&preview)[1].arguments(),
        &["restart", "myna-whisper"]
    );
}

#[test]
fn preview_groups_provider_settings_then_model_engine_and_final_restart() {
    let preview = ApplyPreview::new(
        backend(),
        vec![
            StagedChange::new(
                "model",
                ConfigValue::Text("old-model".into()),
                ConfigValue::Text("new model; untouched".into()),
            )
            .unwrap(),
            StagedChange::new(
                "engine",
                ConfigValue::Text("cpu".into()),
                ConfigValue::Text("auto".into()),
            )
            .unwrap(),
            StagedChange::new(
                "verbose",
                ConfigValue::Boolean(false),
                ConfigValue::Boolean(true),
            )
            .unwrap(),
        ],
    )
    .unwrap();

    let requests = apply_requests(&preview);
    let argv: Vec<Vec<&str>> = requests
        .iter()
        .map(|operation| operation.arguments().iter().map(String::as_str).collect())
        .collect::<Vec<_>>();
    assert_eq!(
        argv,
        vec![
            modelctl_set(&["verbose=true"]),
            vec![
                "run",
                "myna-parakeet.modelctl",
                "use-model",
                "new model; untouched",
                "--assume-yes",
                "--no-restart",
            ],
            vec![
                "run",
                "myna-parakeet.modelctl",
                "use-engine",
                "--auto",
                "--assume-yes",
                "--no-restart",
            ],
            vec!["restart", "myna-parakeet"],
            vec!["run", "myna-parakeet.modelctl", "prune-cache"],
        ]
    );
}

#[test]
fn selector_change_without_resolved_modelctl_is_invalid() {
    let error = ApplyPreview::new(
        BackendIdentity::new("myna-parakeet", "provider"),
        vec![
            StagedChange::new(
                "model",
                ConfigValue::Text("old".into()),
                ConfigValue::Text("new".into()),
            )
            .unwrap(),
        ],
    )
    .unwrap_err();

    assert!(matches!(error, PrepareApplyError::Invalid(_)));
}

#[test]
fn non_auto_engine_uses_explicit_modelctl_value() {
    let preview = ApplyPreview::new(
        backend(),
        vec![
            StagedChange::new(
                "engine",
                ConfigValue::Text("cpu".into()),
                ConfigValue::Text("tensorrt".into()),
            )
            .unwrap(),
        ],
    )
    .unwrap();

    assert_eq!(
        apply_requests(&preview)[0].arguments(),
        &[
            "run",
            "myna-parakeet.modelctl",
            "use-engine",
            "tensorrt",
            "--assume-yes",
            "--no-restart",
        ]
    );
}

#[test]
fn selector_readback_uses_modelctl_models_and_engines() {
    let preview = ApplyPreview::new(
        backend(),
        vec![
            StagedChange::new(
                "model",
                ConfigValue::Text("old".into()),
                ConfigValue::Text("parakeet-tdt-0.6b-v3".into()),
            )
            .unwrap(),
            StagedChange::new(
                "engine",
                ConfigValue::Text("old".into()),
                ConfigValue::Text("cpu".into()),
            )
            .unwrap(),
        ],
    )
    .unwrap();
    let snapshot = snapshot_with_configuration("");

    assert_eq!(
        read_back_mismatches(&preview, &snapshot),
        <[ReadBackMismatch; 0]>::default()
    );
}

#[test]
fn auto_engine_readback_accepts_a_compatible_resolved_engine() {
    let preview = ApplyPreview::new(
        backend(),
        vec![
            StagedChange::new(
                "engine",
                ConfigValue::Text("tensorrt".into()),
                ConfigValue::Text("auto".into()),
            )
            .unwrap(),
        ],
    )
    .unwrap();
    let snapshot = snapshot_with_configuration("");

    assert_eq!(
        read_back_mismatches(&preview, &snapshot),
        <[ReadBackMismatch; 0]>::default()
    );
}

#[test]
fn prepared_selector_uses_modelctl_app_resolved_by_snapshot() {
    let controller = BackendController::detached();
    let request = controller.begin_discovery();
    controller.complete_discovery(
        request,
        Ok(crate::domain::ConnectionSnapshot::new(
            vec![BackendIdentity::new("myna-parakeet", "provider")],
            crate::domain::ActiveBackendState::Connected(BackendIdentity::new(
                "myna-parakeet",
                "provider",
            )),
        )),
    );
    let mut snapshot = snapshot_with_configuration("verbose: false\n");
    snapshot.set_identity(backend());
    snapshot.set_models(
        parse_model_options(r#"{"active-model":"old","models":[{"name":"old"},{"name":"new"}]}"#)
            .unwrap(),
    );
    let request = controller.begin_snapshot("myna-parakeet").unwrap();
    controller.complete_snapshot(request, snapshot);
    let preview = prepare_change(
        &controller.page("myna-parakeet").unwrap(),
        "model",
        ConfigValue::Text("new".into()),
    )
    .unwrap();

    assert_eq!(
        apply_requests(&preview)[0].arguments(),
        &[
            "run",
            "myna-parakeet.modelctl",
            "use-model",
            "new",
            "--assume-yes",
            "--no-restart",
        ]
    );
}

#[test]
fn every_change_ends_in_an_explicit_restart() {
    let preview = ApplyPreview::new(
        backend(),
        vec![
            StagedChange::new(
                "verbose",
                ConfigValue::Boolean(false),
                ConfigValue::Boolean(true),
            )
            .unwrap(),
        ],
    )
    .unwrap();

    assert_eq!(
        apply_requests(&preview).last().unwrap().arguments(),
        &["restart", "myna-parakeet"]
    );
}

#[test]
fn invalid_values_are_reported_before_authorization() {
    let controller = BackendController::detached();
    let request = controller.begin_discovery();
    controller.complete_discovery(
        request,
        Ok(crate::domain::ConnectionSnapshot::new(
            vec![BackendIdentity::new("myna-parakeet", "provider")],
            crate::domain::ActiveBackendState::Connected(BackendIdentity::new(
                "myna-parakeet",
                "provider",
            )),
        )),
    );
    let request = controller.begin_snapshot("myna-parakeet").unwrap();
    controller.complete_snapshot(
        request,
        snapshot_with_configuration("sleep-idle-seconds: 30\nverbose: false\n"),
    );
    let error = prepare_change(
        &controller.page("myna-parakeet").unwrap(),
        "sleep-idle-seconds",
        ConfigValue::Text("not-a-number".into()),
    )
    .unwrap_err();

    match error {
        PrepareApplyError::Invalid(issues) => {
            assert_eq!(issues.len(), 1);
            assert_eq!(issues[0].title(), "Unload when idle (seconds)");
            assert_eq!(
                issues[0].message(),
                "value must be a non-negative whole number"
            );
        }
        other @ PrepareApplyError::NoChanges => {
            panic!("expected validation error, got {other:?}")
        }
    }
}

#[test]
fn authorization_denial_is_distinct() {
    let preview = ApplyPreview::new(
        backend(),
        vec![
            StagedChange::new(
                "verbose",
                ConfigValue::Boolean(false),
                ConfigValue::Boolean(true),
            )
            .unwrap(),
        ],
    )
    .unwrap();
    let runtime = FakeConfigurator::scripted([Err(SystemConfiguratorError::authorization_denied(
        "pkexec",
        vec![
            "snap".into(),
            "set".into(),
            "myna-parakeet".into(),
            "verbose=true".into(),
        ],
        Some(126),
        "Not authorized",
    ))]);
    let repository = FakeRepository {
        snapshots: Rc::new(RefCell::new(VecDeque::new())),
    };

    let result = block_on(execute_backend_apply(
        &preview,
        &runtime,
        &repository,
        CancellationToken::new(),
    ));

    assert!(matches!(
        result,
        Err(ApplyFailure::AuthorizationDenied { .. })
    ));
    assert_eq!(runtime.call_count(), 1);
}

#[test]
fn configure_hook_rejection_is_distinct() {
    let preview = ApplyPreview::new(
        backend(),
        vec![
            StagedChange::new(
                "verbose",
                ConfigValue::Boolean(false),
                ConfigValue::Boolean(true),
            )
            .unwrap(),
        ],
    )
    .unwrap();
    let runtime = FakeConfigurator::scripted([Err(SystemConfiguratorError::values_rejected(
        "pkexec",
        vec![
            "snap".into(),
            "set".into(),
            "myna-parakeet".into(),
            "verbose=true".into(),
        ],
        Some(1),
        "configure hook rejected verbose=true",
    ))]);
    let repository = FakeRepository {
        snapshots: Rc::new(RefCell::new(VecDeque::new())),
    };

    let result = block_on(execute_backend_apply(
        &preview,
        &runtime,
        &repository,
        CancellationToken::new(),
    ));

    assert!(matches!(result, Err(ApplyFailure::ValuesRejected { .. })));
    assert_eq!(runtime.call_count(), 1);
}

#[test]
fn execution_cancellation_is_distinct() {
    let preview = ApplyPreview::new(
        backend(),
        vec![
            StagedChange::new(
                "verbose",
                ConfigValue::Boolean(false),
                ConfigValue::Boolean(true),
            )
            .unwrap(),
        ],
    )
    .unwrap();
    let runtime = FakeConfigurator::scripted([Err(SystemConfiguratorError::Cancelled)]);
    let repository = FakeRepository {
        snapshots: Rc::new(RefCell::new(VecDeque::new())),
    };

    let result = block_on(execute_backend_apply(
        &preview,
        &runtime,
        &repository,
        CancellationToken::new(),
    ));

    assert!(matches!(result, Err(ApplyFailure::CancelledExecution)));
    assert_eq!(runtime.call_count(), 1);
}

#[test]
fn cancellation_after_write_is_reported_as_unverified() {
    let preview = ApplyPreview::new(
        backend(),
        vec![
            StagedChange::new(
                "verbose",
                ConfigValue::Boolean(false),
                ConfigValue::Boolean(true),
            )
            .unwrap(),
        ],
    )
    .unwrap();
    let runtime = FakeConfigurator::scripted([Ok(successful_results(&preview))]);
    let repository = CancelOnReadRepository {
        snapshot: snapshot_with_configuration("verbose: true\n"),
    };

    let result = block_on(execute_backend_apply(
        &preview,
        &runtime,
        &repository,
        CancellationToken::new(),
    ));

    assert!(matches!(
        result,
        Err(ApplyFailure::VerificationCancelled { .. })
    ));
    assert_eq!(runtime.call_count(), 1);
}

#[test]
fn cancellation_observed_after_successful_commands_reconciles_before_reporting() {
    let preview = ApplyPreview::new(
        backend(),
        vec![
            StagedChange::new(
                "verbose",
                ConfigValue::Boolean(false),
                ConfigValue::Boolean(true),
            )
            .unwrap(),
        ],
    )
    .unwrap();
    let runtime = FakeConfigurator::scripted([Ok(successful_results(&preview))]);
    let repository = FakeRepository {
        snapshots: Rc::new(RefCell::new(VecDeque::from([snapshot_with_configuration(
            "verbose: true\n",
        )]))),
    };
    let cancellation = CancellationToken::new();
    cancellation.cancel();

    let result = block_on(execute_backend_apply(
        &preview,
        &runtime,
        &repository,
        cancellation,
    ));

    let ApplyFailure::PartialExecution {
        commands, failure, ..
    } = result.unwrap_err()
    else {
        panic!("expected reconciled cancellation");
    };
    assert_eq!(commands.len(), apply_requests(&preview).len());
    assert_eq!(*failure, SystemConfiguratorError::Cancelled);
    assert!(repository.snapshots.borrow().is_empty());
}

#[test]
fn restart_readiness_failures_are_distinct() {
    let preview = ApplyPreview::new(
        backend(),
        vec![
            StagedChange::new(
                "verbose",
                ConfigValue::Boolean(false),
                ConfigValue::Boolean(true),
            )
            .unwrap(),
        ],
    )
    .unwrap();
    let runtime = FakeConfigurator::scripted([Ok(successful_results(&preview))]);
    let mut snapshot = snapshot_with_configuration("verbose: true\n");
    snapshot.set_status(
        crate::adapters::snap::modelctl::parse_status(
            r#"{"engine":"cpu","services":{"myna-parakeet.service":"failed"}}"#,
        )
        .unwrap(),
    );
    let repository = FakeRepository {
        snapshots: Rc::new(RefCell::new(VecDeque::from([snapshot]))),
    };

    let result = block_on(execute_backend_apply(
        &preview,
        &runtime,
        &repository,
        CancellationToken::new(),
    ));

    assert!(matches!(result, Err(ApplyFailure::RestartReadiness { .. })));
    assert_eq!(runtime.call_count(), 1);
}

#[test]
fn readiness_requires_positive_service_health() {
    let mut snapshot = snapshot_with_configuration("verbose: true\n");
    snapshot
        .set_status(crate::adapters::snap::modelctl::parse_status(r#"{"engine":"cpu"}"#).unwrap());

    let failure = readiness_failure(&snapshot);

    assert!(
        failure
            .as_deref()
            .is_some_and(|message| message.contains("no service health"))
    );
}

#[test]
fn transient_restart_unavailability_is_polled_until_ready() {
    let preview = ApplyPreview::new(
        backend(),
        vec![
            StagedChange::new(
                "verbose",
                ConfigValue::Boolean(false),
                ConfigValue::Boolean(true),
            )
            .unwrap(),
        ],
    )
    .unwrap();
    let runtime = FakeConfigurator::scripted([Ok(successful_results(&preview))]);
    let mut restarting = snapshot_with_configuration("verbose: true\n");
    restarting.add_error(crate::domain::BackendSurfaceError::new(
        BackendSurface::Status,
        "backend is restarting",
        "socket unavailable",
    ));
    let ready = snapshot_with_configuration("verbose: true\n");
    let repository = FakeRepository {
        snapshots: Rc::new(RefCell::new(VecDeque::from([restarting, ready]))),
    };

    let result = block_on(execute_backend_apply(
        &preview,
        &runtime,
        &repository,
        CancellationToken::new(),
    ));

    assert!(result.is_ok());
    assert_eq!(runtime.call_count(), 1);
}

#[test]
fn transient_readback_unavailability_is_polled_until_complete() {
    let preview = ApplyPreview::new(
        backend(),
        vec![
            StagedChange::new(
                "verbose",
                ConfigValue::Boolean(false),
                ConfigValue::Boolean(true),
            )
            .unwrap(),
        ],
    )
    .unwrap();
    let runtime = FakeConfigurator::scripted([Ok(successful_results(&preview))]);
    let mut incomplete = snapshot_with_configuration("verbose: true\n");
    incomplete.add_error(crate::domain::BackendSurfaceError::new(
        BackendSurface::ModelctlConfig,
        "backend configuration is temporarily unavailable",
        "snap change in progress",
    ));
    let complete = snapshot_with_configuration("verbose: true\n");
    let repository = FakeRepository {
        snapshots: Rc::new(RefCell::new(VecDeque::from([incomplete, complete]))),
    };

    let result = block_on(execute_backend_apply(
        &preview,
        &runtime,
        &repository,
        CancellationToken::new(),
    ));

    assert!(result.is_ok());
    assert_eq!(runtime.call_count(), 1);
    assert!(repository.snapshots.borrow().is_empty());
}

#[test]
fn provider_config_read_failure_is_not_reported_as_a_value_mismatch() {
    let preview = ApplyPreview::new(
        backend(),
        vec![
            StagedChange::new("ratio", ConfigValue::Number(0.25), ConfigValue::Number(0.5))
                .unwrap(),
        ],
    )
    .unwrap();
    let runtime = FakeConfigurator::scripted([Ok(successful_results(&preview))]);
    let mut readback = snapshot_with_configuration("ratio: 0.25\n");
    readback.add_error(crate::domain::BackendSurfaceError::new(
        BackendSurface::ModelctlConfig,
        "modelctl get failed",
        "read denied",
    ));
    let repository = FakeRepository {
        snapshots: Rc::new(RefCell::new(VecDeque::from(vec![
            readback;
            READINESS_ATTEMPTS
        ]))),
    };

    let result = block_on(execute_backend_apply(
        &preview,
        &runtime,
        &repository,
        CancellationToken::new(),
    ));

    let ApplyFailure::ReadBackUnavailable { errors, .. } = result.unwrap_err() else {
        panic!("expected unavailable read-back");
    };
    assert_eq!(errors[0].surface(), BackendSurface::ModelctlConfig);
    assert_eq!(errors[0].stderr(), "read denied");
}

#[test]
fn a_value_the_model_did_not_keep_is_a_mismatch() {
    let page = page_with_snapshot(snapshot_with_configuration("sleep-idle-seconds: 30\n"));
    let preview = prepare_change(&page, "sleep-idle-seconds", ConfigValue::Integer(60)).unwrap();
    let runtime = FakeConfigurator::scripted([Ok(successful_results(&preview))]);
    let repository = FakeRepository {
        snapshots: Rc::new(RefCell::new(VecDeque::from([snapshot_with_configuration(
            "sleep-idle-seconds: 30\n",
        )]))),
    };

    let result = block_on(execute_backend_apply(
        &preview,
        &runtime,
        &repository,
        CancellationToken::new(),
    ));

    let ApplyFailure::ReadBackMismatch { mismatches, .. } = result.unwrap_err() else {
        panic!("expected mismatch");
    };
    assert_eq!(mismatches.len(), 1);
    assert_eq!(mismatches[0].key(), "sleep-idle-seconds");
    assert_eq!(mismatches[0].actual(), Some(&ConfigValue::Integer(30)));
    assert_eq!(runtime.call_count(), 1);
}

#[test]
fn a_change_is_applied_in_one_authorization_and_read_back() {
    let page = page_with_snapshot(snapshot_with_configuration("verbose: false\n"));
    let preview = prepare_change(&page, "verbose", ConfigValue::Boolean(true)).unwrap();
    let runtime = FakeConfigurator::scripted([Ok(successful_results(&preview))]);
    let repository = FakeRepository {
        snapshots: Rc::new(RefCell::new(VecDeque::from([snapshot_with_configuration(
            "verbose: true\n",
        )]))),
    };

    let result = block_on(execute_backend_apply(
        &preview,
        &runtime,
        &repository,
        CancellationToken::new(),
    ))
    .unwrap();

    assert_eq!(
        result.snapshot().value("verbose"),
        Some(ConfigValue::Boolean(true))
    );
    assert_eq!(runtime.call_count(), 1);
}

#[test]
fn pkexec_adapter_executes_the_shell_free_plan_in_one_invocation() {
    let preview = ApplyPreview::new(
        backend(),
        vec![
            StagedChange::new(
                "verbose",
                ConfigValue::Boolean(false),
                ConfigValue::Boolean(true),
            )
            .unwrap(),
        ],
    )
    .unwrap();
    let runner = FakeCommandRunner::scripted([ok(&plan_output(&apply_requests(&preview), None))]);
    let adapter = SnapRuntime::new(Arc::new(runner.clone())).with_executor("/usr/bin/myna-config");

    let results = block_on(adapter.configure_backend(&preview, CancellationToken::new())).unwrap();

    let calls = runner.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].executable(), "pkexec");
    assert_eq!(calls[0].arguments()[0], "/usr/bin/myna-config");
    assert_eq!(calls[0].arguments()[1], "--apply-plan");
    assert_eq!(
        calls[0].arguments()[2],
        crate::adapters::snap::apply_plan::encode_plan(
            crate::adapters::snap::apply_plan::PlanKind::Apply,
            &apply_requests(&preview)
        )
        .unwrap()
    );
    assert_eq!(results, successful_results(&preview));
}

#[test]
fn later_operation_failure_preserves_success_and_reads_back_persisted_state() {
    let page = page_with_snapshot(snapshot_with_configuration("verbose: false\n"));
    let preview = prepare_change(&page, "verbose", ConfigValue::Boolean(true)).unwrap();
    let runner = FakeCommandRunner::scripted([Err(CommandError::NonZero {
        exit_status: Some(1),
        stdout: plan_output(&apply_requests(&preview), Some((1, "restart failed"))),
        stderr: String::new(),
    })]);
    let adapter = SnapRuntime::new(Arc::new(runner.clone()));
    let repository = FakeRepository {
        snapshots: Rc::new(RefCell::new(VecDeque::from([snapshot_with_configuration(
            "verbose: true\n",
        )]))),
    };

    let result = block_on(execute_backend_apply(
        &preview,
        &adapter,
        &repository,
        CancellationToken::new(),
    ));

    let ApplyFailure::PartialExecution {
        snapshot,
        commands,
        failure,
    } = result.unwrap_err()
    else {
        panic!("expected reconciled partial failure");
    };
    assert!(matches!(
        *failure,
        SystemConfiguratorError::Execution {
            step: FailedStep::Command {
                exit_status: Some(1),
                ref arguments,
                ..
            },
            ..
        } if arguments == &["restart", "myna-parakeet"]
    ));
    assert_eq!(commands.len(), 1);
    assert_eq!(
        commands[0].arguments(),
        apply_requests(&preview)[0].arguments()
    );
    assert_eq!(
        snapshot.configuration().get("verbose"),
        Some(&ConfigValue::Boolean(true))
    );
    assert_eq!(runner.calls().len(), 1);
}

#[test]
fn cancellation_during_the_plan_is_reported_without_read_back() {
    let preview = ApplyPreview::new(
        backend(),
        vec![
            StagedChange::new(
                "verbose",
                ConfigValue::Boolean(false),
                ConfigValue::Boolean(true),
            )
            .unwrap(),
        ],
    )
    .unwrap();
    let runner = FakeCommandRunner::scripted([Err(CommandError::Cancelled)]);
    let adapter = SnapRuntime::new(Arc::new(runner));
    let repository = FakeRepository {
        snapshots: Rc::new(RefCell::new(VecDeque::from([snapshot_with_configuration(
            "verbose: true\n",
        )]))),
    };

    let result = block_on(execute_backend_apply(
        &preview,
        &adapter,
        &repository,
        CancellationToken::new(),
    ));

    assert!(matches!(result, Err(ApplyFailure::CancelledExecution)));
    assert_eq!(repository.snapshots.borrow().len(), 1);
}

#[test]
fn required_apply_stops_when_explicit_restart_fails() {
    let preview = ApplyPreview::new(
        backend(),
        vec![
            StagedChange::new(
                "verbose",
                ConfigValue::Boolean(false),
                ConfigValue::Boolean(true),
            )
            .unwrap(),
        ],
    )
    .unwrap();
    let runner = FakeCommandRunner::scripted([Err(CommandError::NonZero {
        exit_status: Some(1),
        stdout: plan_output(&apply_requests(&preview), Some((1, "restart failed"))),
        stderr: String::new(),
    })]);
    let adapter = SnapRuntime::new(Arc::new(runner.clone()));

    let error =
        block_on(adapter.configure_backend(&preview, CancellationToken::new())).unwrap_err();

    assert_eq!(error.completed().len(), 1);
    assert!(matches!(
        error.error(),
        SystemConfiguratorError::Execution {
            step: FailedStep::Command {
                arguments,
                stderr,
                ..
            },
            ..
        } if arguments == &["restart", "myna-parakeet"]
            && stderr == "restart failed"
    ));
    assert_eq!(runner.calls().len(), 1);
}

#[test]
fn an_apply_waits_for_a_refresh_of_the_backend_to_finish() {
    let page = page_with_snapshot(snapshot_with_configuration("sleep-idle-seconds: 30\n"));
    let preview = prepare_change(&page, "sleep-idle-seconds", ConfigValue::Integer(60)).unwrap();
    let runtime = FakeConfigurator::scripted([Ok(successful_results(&preview))]).refreshing_for(3);
    let repository = FakeRepository {
        snapshots: Rc::new(RefCell::new(VecDeque::from([snapshot_with_configuration(
            "sleep-idle-seconds: 60\n",
        )]))),
    };

    let result = block_on(execute_backend_apply(
        &preview,
        &runtime,
        &repository,
        CancellationToken::new(),
    ));

    assert!(result.is_ok());
    assert!(!runtime.configured_while_refreshing.get());
    assert_eq!(runtime.refreshing.get(), 0);
    assert_eq!(runtime.call_count(), 1);
}

#[test]
fn an_apply_that_outwaits_the_refresh_says_it_is_busy() {
    let page = page_with_snapshot(snapshot_with_configuration("sleep-idle-seconds: 30\n"));
    let preview = prepare_change(&page, "sleep-idle-seconds", ConfigValue::Integer(60)).unwrap();
    let runtime = FakeConfigurator::scripted([]).refreshing_for(usize::MAX);
    let repository = FakeRepository {
        snapshots: Rc::new(RefCell::new(VecDeque::new())),
    };

    let result = block_on(execute_backend_apply(
        &preview,
        &runtime,
        &repository,
        CancellationToken::new(),
    ));

    assert!(matches!(result, Err(ApplyFailure::Busy { .. })));
    assert_eq!(runtime.call_count(), 0);
}
