//! Tests that drive the snap adapter's modelctl and snap commands.

use super::super::page::{ENGINE_RECOVERY, descendants};
use super::super::tests::*;
use super::super::*;
use super::*;
use myna_control::domain::BackendIdentity;
#[test]
fn readback_failure_details_are_complete_copyable_and_privacy_safe() {
    let errors = [
        myna_control::domain::BackendSurfaceError::new(
            myna_control::domain::BackendSurface::ModelctlConfig,
            "command exited with status 1: no such key",
            "private config output",
        ),
        myna_control::domain::BackendSurfaceError::new(
            myna_control::domain::BackendSurface::Models,
            "model list unavailable",
            "",
        ),
    ];

    let details = read_back_failure_details(&errors);
    assert!(details.contains("command exited with status 1: no such key"));
    assert!(details.contains("model list unavailable"));
    assert!(!details.contains("private config output"));
    assert!(!details.contains("snap run"));
}

#[test]
fn a_reconciliation_names_each_failed_surface_in_words() {
    let mut snapshot = myna_control::domain::BackendSnapshot::empty(BackendIdentity::new(
        "myna-parakeet",
        "provider",
    ));
    snapshot.add_error(myna_control::domain::BackendSurfaceError::new(
        myna_control::domain::BackendSurface::Engines,
        "command exited with status 1: permission denied",
        "",
    ));

    let summary = backend_snapshot_reconciliation_summary(&snapshot);
    assert!(
        summary.contains("    Available engines: command exited with status 1: permission denied"),
        "{summary}"
    );
    assert!(!summary.contains("Engines:"), "{summary}");
}

fn pending(operation_token: u64, cancellation: &CancellationToken) -> PendingChange {
    PendingChange {
        key: "streaming".to_owned(),
        value: ConfigValue::Boolean(true),
        operation_token,
        cancellation: cancellation.clone(),
        progress_message: "Applying…".to_owned(),
        progress_detail: None,
        focus: None,
    }
}

#[test]
fn disappearing_backend_signals_apply_but_retains_gate_until_completion() {
    let coordinator = OperationCoordinator::new();
    let operation = coordinator.begin(OperationKind::BackendApply).unwrap();
    let token = operation.cancellation();
    let mut state = BTreeMap::from([(
        "myna-parakeet".to_owned(),
        pending(operation.token(), &token),
    )]);

    cancel_apply_state(&mut state, &coordinator, "myna-parakeet");
    cancel_apply_state(&mut state, &coordinator, "myna-whisper");

    assert!(token.is_cancelled());
    assert!(state.contains_key("myna-parakeet"));
    assert!(coordinator.begin(OperationKind::BackendSwitch).is_err());
    assert!(coordinator.complete(operation.token()));
    assert!(coordinator.begin(OperationKind::BackendSwitch).is_ok());
}

#[test]
fn final_teardown_abandons_the_running_apply() {
    let coordinator = OperationCoordinator::new();
    let operation = coordinator.begin(OperationKind::BackendApply).unwrap();
    let token = operation.cancellation();
    let mut state = BTreeMap::from([(
        "myna-parakeet".to_owned(),
        pending(operation.token(), &token),
    )]);

    abandon_all_apply_state(&mut state, &coordinator);

    assert!(token.is_cancelled());
    assert!(state.is_empty());
    assert_eq!(coordinator.active(), None);
}

#[test]
fn snapds_step_replaces_the_apply_state_on_the_row() {
    let token = CancellationToken::new();
    let mut change = pending(1, &token);
    assert_eq!(change.progress(), "Applying…");

    change.progress_detail = Some("Downloading".to_owned());
    assert_eq!(change.progress(), "Downloading");
}

#[test]
fn a_download_reads_as_sizes() {
    let text = apply_progress_text(&ApplyProgress::Download {
        name: "model-small".to_owned(),
        done: 13_718_564,
        total: 483_966_976,
    });

    // GLib joins number and unit with a no-break space.
    assert_eq!(
        text,
        "Downloading model-small: 13.7\u{a0}MB of 484.0\u{a0}MB"
    );
}

fn parakeet_snapshot() -> myna_control::domain::BackendSnapshot {
    myna_control::domain::BackendSnapshot::empty(BackendIdentity::new("myna-parakeet", "provider"))
}

#[test]
fn only_a_change_that_did_not_take_is_reported() {
    let (snapshot, notice) = apply_report(Err(ApplyFailure::CancelledExecution));
    assert!(snapshot.is_none() && notice.is_none(), "a dismissed prompt");

    let (snapshot, notice) = apply_report(Err(ApplyFailure::RestartReadiness {
        snapshot: Box::new(parakeet_snapshot()),
        message: "The model did not restart.\nserver (failed)".to_owned(),
    }));
    let notice = notice.expect("reported");
    assert!(snapshot.is_some());
    assert!(notice.failed);
    assert_eq!(
        notice.summary,
        "The setting was saved, but the model did not start again."
    );
    assert!(notice.details.contains("server (failed)"));

    let (snapshot, notice) = apply_report(Err(ApplyFailure::ReadBackUnavailable {
        snapshot: Box::new(parakeet_snapshot()),
        errors: vec![myna_control::domain::BackendSurfaceError::new(
            myna_control::domain::BackendSurface::ModelctlConfig,
            "modelctl get failed",
            "",
        )],
    }));
    let notice = notice.expect("reported");
    assert!(snapshot.is_some());
    assert!(!notice.failed, "not confirmed either way");
    assert_eq!(notice.details, "Model settings: modelctl get failed");

    let (snapshot, notice) = apply_report(Err(ApplyFailure::VerificationCancelled {
        commands: Vec::new(),
        snapshot: Box::new(parakeet_snapshot()),
    }));
    assert!(snapshot.is_some());
    assert!(notice.is_some_and(|notice| !notice.failed));

    let (snapshot, notice) = apply_report(Err(ApplyFailure::PartialExecution {
        snapshot: Box::new(parakeet_snapshot()),
        commands: Vec::new(),
        failure: Box::new(myna_control::ports::SystemConfiguratorError::Cancelled),
    }));
    assert!(snapshot.is_some());
    assert_eq!(
        notice.expect("reported").summary,
        "The change was interrupted after it started."
    );
}

pub(in super::super) struct ApplyMachine {
    configuration: RefCell<BTreeMap<String, String>>,
    model: RefCell<String>,
    refusal: RefCell<Option<myna_control::ports::SystemConfiguratorError>>,
    held: std::cell::Cell<bool>,
    /// Unset, a `set` runs but the value does not stick.
    keeping: std::cell::Cell<bool>,
    /// Sits on an engine no model fits, until `use-engine --auto`.
    stuck: std::cell::Cell<bool>,
    plans: RefCell<Vec<Vec<Vec<String>>>>,
}

impl ApplyMachine {
    fn new() -> Self {
        Self {
            configuration: RefCell::new(
                include_str!("../../../../myna-control/tests/fixtures/snap-get.txt")
                    .lines()
                    .filter_map(|line| line.split_once(": "))
                    .map(|(key, value)| (key.to_owned(), value.to_owned()))
                    .collect(),
            ),
            model: RefCell::new("small".to_owned()),
            refusal: RefCell::new(None),
            held: std::cell::Cell::new(false),
            keeping: std::cell::Cell::new(true),
            stuck: std::cell::Cell::new(false),
            plans: RefCell::new(Vec::new()),
        }
    }

    fn plans(&self) -> Vec<Vec<Vec<String>>> {
        self.plans.borrow().clone()
    }
}

#[async_trait::async_trait(?Send)]
impl BackendRepository for ApplyMachine {
    async fn discover(
        &self,
        cancellation: CancellationToken,
    ) -> Result<ConnectionSnapshot, myna_control::domain::BackendSurfaceError> {
        self.refresh(cancellation).await
    }

    async fn read_snapshot(
        &self,
        backend: &BackendIdentity,
        _cancellation: CancellationToken,
    ) -> myna_control::domain::BackendSnapshot {
        let mut snapshot = myna_control::domain::BackendSnapshot::empty(
            backend.clone().with_config_handle("myna-parakeet.modelctl"),
        );
        let configuration =
            self.configuration
                .borrow()
                .iter()
                .fold(String::new(), |mut out, (key, value)| {
                    use std::fmt::Write as _;
                    writeln!(out, "{key}: {value}").unwrap();
                    out
                });
        snapshot.set_backend_configuration(
            myna_control::adapters::snap::modelctl::parse_modelctl_config(&configuration)
                .expect("modelctl parse"),
        );
        snapshot.set_status(
            myna_control::adapters::snap::modelctl::parse_status(if self.stuck.get() {
                include_str!("../../../../myna-control/tests/fixtures/snap-status-no-model.json")
            } else {
                include_str!("../../../../myna-control/tests/fixtures/snap-status.json")
            })
            .expect("status parse"),
        );
        snapshot.set_models(
            myna_control::adapters::snap::modelctl::parse_model_options(&format!(
                r#"{{"active-model":"{}","models":[{{"name":"small"}},{{"name":"base"}}]}}"#,
                self.model.borrow()
            ))
            .expect("models parse"),
        );
        snapshot
    }

    async fn refresh(
        &self,
        _cancellation: CancellationToken,
    ) -> Result<ConnectionSnapshot, myna_control::domain::BackendSurfaceError> {
        Ok(wired(PARAKEET_CONNECTED))
    }
}

#[async_trait::async_trait(?Send)]
impl PackageRuntime for ApplyMachine {
    fn kind(&self) -> myna_control::runtime::RuntimeKind {
        myna_control::runtime::RuntimeKind::Snap
    }

    fn capabilities(&self) -> myna_control::runtime::RuntimeCapabilities {
        myna_control::runtime::RuntimeCapabilities::ALL
    }

    async fn set_up(
        &self,
        _plan: &myna_control::runtime::SetUpPlan,
        _cancellation: CancellationToken,
    ) -> Result<(), myna_control::ports::SystemConfiguratorError> {
        unreachable!("the settings window never sets up")
    }

    async fn install_provider(
        &self,
        _snap: &str,
        _cancellation: CancellationToken,
    ) -> Result<Option<String>, myna_control::ports::SystemConfiguratorError> {
        unreachable!("Model Settings never installs a snap")
    }

    async fn activity(
        &self,
        _change_id: &str,
        _cancellation: CancellationToken,
    ) -> Result<myna_control::activity::Activity, String> {
        unreachable!("Model Settings never follows an install")
    }

    async fn switch_connection(
        &self,
        _plan: &myna_control::active_backend::SwitchPlan,
        _cancellation: CancellationToken,
    ) -> Result<
        Vec<myna_control::domain::CommandResult>,
        myna_control::ports::SystemConfiguratorFailure,
    > {
        unreachable!("Model Settings never switches models")
    }

    async fn restart_daemon(
        &self,
        _cancellation: CancellationToken,
    ) -> Result<(), myna_control::ports::SystemConfiguratorError> {
        unreachable!("Model Settings never restarts Myna")
    }

    async fn configure_backend(
        &self,
        preview: &ApplyPreview,
        _cancellation: CancellationToken,
    ) -> Result<
        Vec<myna_control::domain::CommandResult>,
        myna_control::ports::SystemConfiguratorFailure,
    > {
        self.plans.borrow_mut().push(
            myna_control::adapters::snap::modelctl::apply_requests(preview)
                .iter()
                .map(|operation| operation.arguments().to_vec())
                .collect(),
        );
        while self.held.get() {
            glib::timeout_future(std::time::Duration::from_millis(5)).await;
        }
        if let Some(error) = self.refusal.borrow_mut().take() {
            return Err(myna_control::ports::SystemConfiguratorFailure::new(
                Vec::new(),
                error,
            ));
        }
        let mut results = Vec::new();
        for operation in myna_control::adapters::snap::modelctl::apply_requests(preview) {
            let arguments = operation.arguments();
            match arguments.get(2).map(String::as_str) {
                Some("set") if self.keeping.get() => {
                    for assignment in &arguments[3..] {
                        if let Some((key, value)) = assignment.split_once('=') {
                            self.configuration
                                .borrow_mut()
                                .insert(key.to_owned(), value.to_owned());
                        }
                    }
                }
                Some("use-model") => *self.model.borrow_mut() = arguments[3].clone(),
                Some("use-engine") if arguments.get(3).map(String::as_str) == Some("--auto") => {
                    self.stuck.set(false);
                }
                _ => {}
            }
            results.push(myna_control::domain::CommandResult::new(
                operation.executable(),
                arguments.to_vec(),
                Some(0),
                "",
                "",
            ));
        }
        Ok(results)
    }
}

/// Model Settings over [`ApplyMachine`], on screen with its page read.
pub(in super::super) fn applying_ui() -> (Rc<BackendUi>, Rc<ApplyMachine>, adw::Window) {
    applying_ui_of_height(600)
}

fn applying_ui_of_height(height: i32) -> (Rc<BackendUi>, Rc<ApplyMachine>, adw::Window) {
    ui::register_resources();
    let machine = Rc::new(ApplyMachine::new());
    let repo = Rc::clone(&machine);
    let runtime = Rc::clone(&machine);
    let controller = BackendController::new(repo);
    let TestUi { ui, view_stack } = test_ui_ports(controller, Vec::new(), runtime);
    ui.controller.observe({
        let ui = Rc::downgrade(&ui);
        move |event| {
            if let Some(ui) = ui.upgrade() {
                ui.on_controller_event(event);
            }
        }
    });
    ui.overlay.set_child(Some(&view_stack));
    let window = adw::Window::builder()
        .default_width(800)
        .default_height(height)
        .content(&ui.overlay)
        .build();
    window.present();
    view_stack.set_visible_child_name("model-settings");
    ui.set_backend_shown(true);
    let request = ui.controller.begin_discovery();
    ui.controller
        .complete_discovery(request, Ok(wired(PARAKEET_CONNECTED)));
    settle(|| setting::<adw::SwitchRow>(&ui, "streaming").is_some());
    (ui, machine, window)
}

fn setting<T: IsA<gtk::Widget>>(ui: &BackendUi, key: &str) -> Option<T> {
    let page = ui.backend_slot.child()?;
    find_named_descendant(page.upcast_ref(), &setting_widget_name(key))?
        .downcast()
        .ok()
}

fn applied(ui: &BackendUi) -> bool {
    ui.apply_state.borrow().is_empty() && ui.operation_coordinator.active().is_none()
}

pub(in super::super) fn toasts(ui: &BackendUi) -> Vec<String> {
    descendants(ui.overlay.upcast_ref())
        .into_iter()
        .filter(|widget| widget.type_().name() == "AdwToastWidget")
        .flat_map(|toast| descendants(&toast))
        .filter_map(|widget| widget.downcast::<gtk::Label>().ok())
        .filter(WidgetExt::is_visible)
        .map(|label| label.label().to_string())
        .collect()
}

fn argv(plan: &[&[&str]]) -> Vec<Vec<String>> {
    plan.iter()
        .map(|operation| operation.iter().map(|&part| part.to_owned()).collect())
        .collect()
}

const STREAMING_OFF: &[&[&str]] = &[
    &[
        "run",
        "myna-parakeet.modelctl",
        "set",
        "streaming=false",
        "--assume-yes",
        "--no-restart",
    ],
    &["restart", "myna-parakeet"],
];

#[test]
fn a_switch_applies_its_change_at_once_and_a_success_says_nothing() {
    on_gtk_thread(|| {
        let (ui, machine, window) = applying_ui();
        let switch = setting::<adw::SwitchRow>(&ui, "streaming").expect("streaming row");
        assert!(switch.is_active());

        switch.set_active(false);
        settle(|| !machine.plans().is_empty() && applied(&ui));

        assert_eq!(machine.plans(), [argv(STREAMING_OFF)]);
        let switch = setting::<adw::SwitchRow>(&ui, "streaming").expect("streaming row");
        assert!(!switch.is_active(), "the row shows the read-back value");
        assert!(toasts(&ui).is_empty(), "{:?}", toasts(&ui));
        window.destroy();
    });
}

#[test]
fn while_a_change_applies_its_row_says_so_and_the_others_wait() {
    on_gtk_thread(|| {
        let (ui, machine, window) = applying_ui();
        machine.held.set(true);
        setting::<adw::SwitchRow>(&ui, "streaming")
            .expect("streaming row")
            .set_active(false);
        settle(|| !machine.plans().is_empty());

        let row = setting::<adw::SwitchRow>(&ui, "streaming").expect("streaming row");
        assert!(!row.is_active(), "the row shows the value it changes to");
        assert_eq!(
            row.subtitle().as_deref(),
            Some("Applying and restarting the model…")
        );
        assert!(
            descendants(row.upcast_ref())
                .iter()
                .any(ObjectExt::is::<gtk::Spinner>)
        );
        let other = setting::<adw::EntryRow>(&ui, "sleep-idle-seconds").expect("idle row");
        assert!(!other.is_sensitive(), "one change at a time");
        assert_eq!(
            ui.operation_coordinator.active(),
            Some(OperationKind::BackendApply)
        );

        ui.show_apply_progress(
            "myna-parakeet",
            Some("Downloading model-small: 1 MB of 2 MB".to_owned()),
        );
        let row = setting::<adw::SwitchRow>(&ui, "streaming").expect("streaming row");
        assert_eq!(
            row.subtitle().as_deref(),
            Some("Downloading model-small: 1 MB of 2 MB")
        );
        ui.rebuild_backend_page("myna-parakeet");
        let row = setting::<adw::SwitchRow>(&ui, "streaming").expect("streaming row");
        assert_eq!(
            row.subtitle().as_deref(),
            Some("Downloading model-small: 1 MB of 2 MB"),
            "a rebuild keeps the last progress"
        );

        machine.held.set(false);
        settle(|| applied(&ui));
        let other = setting::<adw::EntryRow>(&ui, "sleep-idle-seconds").expect("idle row");
        assert!(other.is_sensitive());
        window.destroy();
    });
}

#[test]
fn a_refused_change_puts_the_row_back_and_says_so() {
    on_gtk_thread(|| {
        let (ui, machine, window) = applying_ui();
        *machine.refusal.borrow_mut() = Some(
            myna_control::ports::SystemConfiguratorError::authorization_denied(
                "pkexec",
                Vec::new(),
                Some(127),
                "Not authorized",
            ),
        );
        setting::<adw::SwitchRow>(&ui, "streaming")
            .expect("streaming row")
            .set_active(false);
        settle(|| !machine.plans().is_empty() && applied(&ui) && !toasts(&ui).is_empty());

        let row = setting::<adw::SwitchRow>(&ui, "streaming").expect("streaming row");
        assert!(row.is_active(), "the row shows what the model still has");
        assert_eq!(
            toasts(&ui),
            ["Changing “Streaming output” failed", "Details"]
        );
        let details = descendants(ui.overlay.upcast_ref())
            .into_iter()
            .filter_map(|widget| widget.downcast::<gtk::Button>().ok())
            .find(|button| button.label().as_deref() == Some("Details"))
            .expect("details button");
        details.emit_clicked();
        let report = || {
            window
                .visible_dialog()
                .and_then(|dialog| dialog.downcast::<ui::OperationErrorDialog>().ok())
        };
        settle(|| report().is_some());
        let report = report().expect("the report opened");
        assert_eq!(
            report.heading().as_deref(),
            Some("Changing “Streaming output” failed")
        );
        assert!(report.details_text().contains("Not authorized"));
        window.destroy();
    });
}

#[test]
fn a_dismissed_prompt_puts_the_row_back_silently() {
    on_gtk_thread(|| {
        let (ui, machine, window) = applying_ui();
        *machine.refusal.borrow_mut() =
            Some(myna_control::ports::SystemConfiguratorError::Cancelled);
        setting::<adw::SwitchRow>(&ui, "streaming")
            .expect("streaming row")
            .set_active(false);
        settle(|| !machine.plans().is_empty() && applied(&ui));

        let row = setting::<adw::SwitchRow>(&ui, "streaming").expect("streaming row");
        assert!(row.is_active());
        for _ in 0..20 {
            glib::MainContext::default().iteration(false);
        }
        assert!(toasts(&ui).is_empty(), "{:?}", toasts(&ui));
        window.destroy();
    });
}

#[test]
fn an_entry_applies_on_enter_never_per_keystroke() {
    on_gtk_thread(|| {
        let (ui, machine, window) = applying_ui();
        let entry = setting::<adw::EntryRow>(&ui, "sleep-idle-seconds").expect("idle row");
        assert_eq!(entry.text().as_str(), "300");
        for typed in ["6", "60"] {
            entry.set_text(typed);
        }
        for _ in 0..20 {
            glib::MainContext::default().iteration(false);
        }
        assert!(machine.plans().is_empty(), "typing applied");

        entry.emit_by_name::<()>("apply", &[]);
        settle(|| !machine.plans().is_empty() && applied(&ui));

        assert_eq!(
            machine.plans(),
            [argv(&[
                &[
                    "run",
                    "myna-parakeet.modelctl",
                    "set",
                    "sleep-idle-seconds=60",
                    "--assume-yes",
                    "--no-restart",
                ],
                &["restart", "myna-parakeet"],
            ])]
        );
        let entry = setting::<adw::EntryRow>(&ui, "sleep-idle-seconds").expect("idle row");
        assert_eq!(entry.text().as_str(), "60");
        window.destroy();
    });
}

#[test]
fn an_invalid_entry_is_refused_before_any_prompt() {
    on_gtk_thread(|| {
        let (ui, machine, window) = applying_ui();
        let entry = setting::<adw::EntryRow>(&ui, "sleep-idle-seconds").expect("idle row");
        entry.set_text("soon");
        entry.emit_by_name::<()>("apply", &[]);
        settle(|| !toasts(&ui).is_empty());

        assert_eq!(machine.plans(), <[Vec<Vec<String>>; 0]>::default());
        assert_eq!(
            toasts(&ui),
            ["Unload when idle (seconds): value must be a non-negative whole number"]
        );
        let entry = setting::<adw::EntryRow>(&ui, "sleep-idle-seconds").expect("idle row");
        assert_eq!(entry.text().as_str(), "300", "the row is put back");
        window.destroy();
    });
}

#[test]
fn choosing_a_model_applies_it() {
    on_gtk_thread(|| {
        let (ui, machine, window) = applying_ui();
        let combo = setting::<adw::ComboRow>(&ui, "model").expect("model row");
        assert_eq!(combo.selected(), 0);

        combo.set_selected(1);
        settle(|| !machine.plans().is_empty() && applied(&ui));

        assert_eq!(
            machine.plans()[0][0],
            [
                "run",
                "myna-parakeet.modelctl",
                "use-model",
                "base",
                "--assume-yes",
                "--no-restart",
            ]
        );
        let combo = setting::<adw::ComboRow>(&ui, "model").expect("model row");
        assert_eq!(combo.selected(), 1);
        window.destroy();
    });
}

#[test]
fn the_changed_row_keeps_the_focus() {
    on_gtk_thread(|| {
        let (ui, machine, window) = applying_ui();
        let switch = setting::<adw::SwitchRow>(&ui, "streaming").expect("streaming row");
        switch.grab_focus();
        switch.set_active(false);
        settle(|| !machine.plans().is_empty() && applied(&ui));
        for _ in 0..20 {
            glib::MainContext::default().iteration(false);
        }

        let switch = setting::<adw::SwitchRow>(&ui, "streaming").expect("streaming row");
        let focus = GtkWindowExt::focus(&window).expect("a focus widget");
        assert!(
            focus == switch.clone().upcast::<gtk::Widget>() || focus.is_ancestor(&switch),
            "focus is on {focus:?}"
        );
        window.destroy();
    });
}

#[test]
fn the_changing_row_stays_legible_but_takes_no_input() {
    on_gtk_thread(|| {
        let (ui, machine, window) = applying_ui();
        machine.held.set(true);
        setting::<adw::SwitchRow>(&ui, "streaming")
            .expect("streaming row")
            .set_active(false);
        settle(|| !machine.plans().is_empty());

        let row = setting::<adw::SwitchRow>(&ui, "streaming").expect("streaming row");
        // Insensitive would dim its progress line with the rest.
        assert!(row.is_sensitive(), "the progress line is dimmed");
        assert!(!row.can_target() && !row.can_focus(), "the row takes input");

        let entry = setting::<adw::EntryRow>(&ui, "sleep-idle-seconds").expect("idle row");
        assert!(!entry.is_sensitive());
        machine.held.set(false);
        settle(|| applied(&ui));
        let row = setting::<adw::SwitchRow>(&ui, "streaming").expect("streaming row");
        assert!(row.can_target() && row.can_focus());
        window.destroy();
    });
}

#[test]
fn a_changing_entry_shows_its_progress_at_its_end() {
    on_gtk_thread(|| {
        let (ui, machine, window) = applying_ui();
        machine.held.set(true);
        let entry = setting::<adw::EntryRow>(&ui, "sleep-idle-seconds").expect("idle row");
        entry.set_text("60");
        entry.emit_by_name::<()>("apply", &[]);
        settle(|| !machine.plans().is_empty());

        let row = setting::<adw::EntryRow>(&ui, "sleep-idle-seconds").expect("idle row");
        assert_eq!(row.text().as_str(), "60");
        assert!(row.is_sensitive() && !row.can_focus() && !row.can_target());
        let progress = || {
            let row = setting::<adw::EntryRow>(&ui, "sleep-idle-seconds").expect("idle row");
            find_named_descendant(row.upcast_ref(), APPLY_PROGRESS)
                .and_downcast::<gtk::Label>()
                .map(|label| label.label().to_string())
        };
        assert_eq!(
            progress().as_deref(),
            Some("Applying and restarting the model…")
        );
        assert!(
            !descendants(row.upcast_ref())
                .iter()
                .any(|widget| widget.has_css_class("edit-icon") && widget.is_visible()),
            "the pencil still offers to edit"
        );
        ui.show_apply_progress("myna-parakeet", Some("Waiting for snapd".to_owned()));
        assert_eq!(progress().as_deref(), Some("Waiting for snapd"));
        machine.held.set(false);
        settle(|| applied(&ui));
        window.destroy();
    });
}

/// The scrolled window of the shown page, not of a row inside it.
fn scrolled(ui: &BackendUi) -> gtk::ScrolledWindow {
    let page = ui
        .backend_slot
        .child()
        .and_downcast::<ui::BackendPage>()
        .expect("backend page shown");
    descendants(page.preferences_page().upcast_ref())
        .into_iter()
        .filter_map(|widget| widget.downcast::<gtk::ScrolledWindow>().ok())
        .last()
        .expect("the page scrolls")
}

#[test]
fn a_rebuild_keeps_the_page_where_the_user_scrolled_it() {
    on_gtk_thread(|| {
        let (ui, _machine, window) = applying_ui_of_height(240);
        let adjustment = scrolled(&ui).vadjustment();
        settle(|| adjustment.upper() > adjustment.page_size() + 100.0);
        adjustment.set_value(100.0);
        let shown = ui.backend_slot.child();

        ui.rebuild_backend_page("myna-parakeet");
        for _ in 0..20 {
            glib::MainContext::default().iteration(false);
        }

        assert_eq!(ui.backend_slot.child(), shown, "the page was replaced");
        assert_eq!(scrolled(&ui).vadjustment().value(), 100.0);
        window.destroy();
    });
}

#[test]
fn applying_a_focused_entry_keeps_the_page_where_it_was() {
    on_gtk_thread(|| {
        let (ui, machine, window) = applying_ui_of_height(240);
        let adjustment = scrolled(&ui).vadjustment();
        settle(|| adjustment.upper() > adjustment.page_size() + 100.0);
        let bottom = adjustment.upper() - adjustment.page_size();
        adjustment.set_value(bottom);
        let entry = setting::<adw::EntryRow>(&ui, "sleep-idle-seconds").expect("idle row");
        entry.grab_focus();
        entry.set_text("60");
        let settled = || {
            for _ in 0..50 {
                glib::MainContext::default().iteration(false);
            }
            scrolled(&ui).vadjustment().value()
        };
        assert_eq!(settled(), bottom);

        machine.held.set(true);
        entry.emit_by_name::<()>("apply", &[]);
        settle(|| !machine.plans().is_empty());
        assert_eq!(settled(), bottom, "starting the change scrolled the page");
        let focus = GtkWindowExt::focus(&window);
        assert!(
            focus.is_none(),
            "the focus moved to {:?}",
            focus.map(|widget| widget.widget_name())
        );

        machine.held.set(false);
        settle(|| applied(&ui));
        assert_eq!(settled(), bottom, "finishing the change scrolled the page");
        let entry = setting::<adw::EntryRow>(&ui, "sleep-idle-seconds").expect("idle row");
        let focus = GtkWindowExt::focus(&window).expect("a focus widget");
        assert!(focus.is_ancestor(&entry), "the focus left the row");
        assert_eq!(entry.selection_bounds(), None, "the value is selected");
        window.destroy();
    });
}

#[test]
fn a_value_the_model_does_not_keep_is_reported() {
    on_gtk_thread(|| {
        let (ui, machine, window) = applying_ui();
        machine.keeping.set(false);
        setting::<adw::SwitchRow>(&ui, "streaming")
            .expect("streaming row")
            .set_active(false);
        settle(|| !machine.plans().is_empty() && applied(&ui) && !toasts(&ui).is_empty());

        assert!(
            setting::<adw::SwitchRow>(&ui, "streaming")
                .expect("streaming row")
                .is_active()
        );
        assert_eq!(
            toasts(&ui),
            ["Changing “Streaming output” failed", "Details"]
        );
        descendants(ui.overlay.upcast_ref())
            .into_iter()
            .filter_map(|widget| widget.downcast::<gtk::Button>().ok())
            .find(|button| button.label().as_deref() == Some("Details"))
            .expect("details button")
            .emit_clicked();
        let report = || {
            window
                .visible_dialog()
                .and_then(|dialog| dialog.downcast::<ui::OperationErrorDialog>().ok())
        };
        settle(|| report().is_some());
        let details = report().expect("the report opened").details_text();
        assert!(
            details.contains("streaming: asked for false, read back true"),
            "{details}"
        );
        window.destroy();
    });
}

fn labels(ui: &BackendUi) -> Vec<String> {
    let page = ui.backend_slot.child().expect("the page");
    descendants(&page)
        .into_iter()
        .filter_map(|widget| widget.downcast::<gtk::Label>().ok())
        .map(|label| label.label().to_string())
        .collect()
}

const READ_ONLY_NOTICE: &str =
    "How Myna is installed sets these. They are shown as the model reports them.";

#[test]
fn a_runtime_that_configures_nothing_shows_the_settings_without_editing() {
    on_gtk_thread(|| {
        let _profile =
            ui::capabilities::scoped(myna_control::runtime::RuntimeCapabilities::READ_ONLY);
        let (ui, _machine, window) = applying_ui();

        let streaming = setting::<adw::SwitchRow>(&ui, "streaming").expect("streaming row");
        let idle = setting::<adw::EntryRow>(&ui, "sleep-idle-seconds").expect("idle row");
        assert!(!streaming.is_sensitive() && !idle.is_sensitive());
        assert!(labels(&ui).iter().any(|text| text == READ_ONLY_NOTICE));
        window.destroy();
    });
}

#[test]
fn a_runtime_that_configures_edits_the_settings_with_no_notice() {
    on_gtk_thread(|| {
        let _profile = ui::capabilities::scoped(myna_control::runtime::RuntimeCapabilities::ALL);
        let (ui, _machine, window) = applying_ui();

        let streaming = setting::<adw::SwitchRow>(&ui, "streaming").expect("streaming row");
        assert!(streaming.is_sensitive());
        assert!(!labels(&ui).iter().any(|text| text == READ_ONLY_NOTICE));
        window.destroy();
    });
}

fn recovery_row(ui: &BackendUi) -> Option<adw::ActionRow> {
    find_named_descendant(ui.backend_slot.child()?.upcast_ref(), ENGINE_RECOVERY)?
        .downcast()
        .ok()
}

fn notices(ui: &BackendUi) -> usize {
    descendants(ui.backend_slot.child().expect("page").upcast_ref())
        .iter()
        .filter_map(|widget| widget.downcast_ref::<adw::ActionRow>())
        .filter(|row| row.title() == "Needs attention")
        .count()
}

#[test]
fn a_backend_with_no_model_fitting_offers_the_automatic_engine_and_clears_on_it() {
    on_gtk_thread(|| {
        let (ui, machine, window) = applying_ui();
        assert!(recovery_row(&ui).is_none(), "nothing to recover from");
        machine.stuck.set(true);
        ui.trigger_snapshot("myna-parakeet");
        settle(|| recovery_row(&ui).is_some());
        assert_eq!(notices(&ui), 1);

        machine.held.set(true);
        let row = recovery_row(&ui).expect("recovery row");
        let button = descendants(row.upcast_ref())
            .into_iter()
            .find_map(|widget| widget.downcast::<gtk::Button>().ok())
            .expect("the row's button");
        button.emit_clicked();
        settle(|| !machine.plans().is_empty());

        let row = recovery_row(&ui).expect("the row stays for its progress");
        assert!(
            descendants(row.upcast_ref())
                .iter()
                .any(ObjectExt::is::<gtk::Spinner>),
            "progress while it runs"
        );
        assert_eq!(
            row.subtitle().as_deref(),
            Some("Applying and restarting the model…")
        );
        assert!(
            machine.plans()[0]
                .iter()
                .any(
                    |operation| operation.get(2).map(String::as_str) == Some("use-engine")
                        && operation.get(3).map(String::as_str) == Some("--auto")
                ),
            "{:?}",
            machine.plans()
        );

        machine.held.set(false);
        settle(|| applied(&ui));
        assert!(recovery_row(&ui).is_none(), "the notice clears");
        assert_eq!(notices(&ui), 0);
        window.destroy();
    });
}
