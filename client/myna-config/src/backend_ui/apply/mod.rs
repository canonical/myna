//! Model-setting apply lifecycle, progress polling, and failure reporting.

use std::collections::BTreeMap;
use std::rc::Rc;

use gtk::glib;
use gtk4 as gtk;
use libadwaita as adw;
use libadwaita::prelude::*;

use myna_control::activity::ApplyProgress;
use myna_control::backend_apply::{
    ApplyFailure, ApplyPreview, ApplySuccess, PrepareApplyError, ValidationIssue,
    execute_backend_apply, prepare_change,
};
use myna_control::command::CancellationToken;
use myna_control::diagnostics;
use myna_control::domain::{ConfigValue, StagedChange};
use myna_control::failure::failure_details;
pub(crate) use myna_control::failure::system_error_details;
use myna_control::markup::escape_markup;
use myna_control::operation_gate::{OperationCoordinator, OperationKind};

use super::BackendUi;
use super::diagnostics::{
    diagnostic_surface_label, problem_from_surface_error, service_state_label,
};
use super::page::{
    APPLY_PROGRESS, APPLY_PROGRESS_INTERVAL, BackendFocus, ENGINE_RECOVERY, config_value_display,
    find_named_descendant, setting_widget_name,
};

/// The one Model Settings change being applied, from the user's change until the
/// read-back: every change applies on its own.
pub(super) struct PendingChange {
    key: String,
    /// Shown on the row while it applies.
    value: ConfigValue,
    operation_token: u64,
    cancellation: CancellationToken,
    /// The apply's own state.
    progress_message: String,
    /// What snapd is doing for it, as last polled.
    progress_detail: Option<String>,
    /// The row to focus once the change is done, since the page is rebuilt.
    focus: Option<BackendFocus>,
}

impl PendingChange {
    /// The line the changed row shows: what snapd is doing, else the
    /// apply's own state.
    fn progress(&self) -> &str {
        self.progress_detail
            .as_deref()
            .unwrap_or(&self.progress_message)
    }
}

/// What a page rebuild shows of the change being applied.
#[derive(Clone, Debug)]
pub(super) struct ApplyingView {
    pub(super) key: String,
    pub(super) value: ConfigValue,
    pub(super) progress: String,
}

/// Signals a vanished backend's apply to stop. The entry, and with it the
/// operation gate, stays until the apply returns.
pub(super) fn cancel_apply_state(
    state: &mut BTreeMap<String, PendingChange>,
    coordinator: &OperationCoordinator,
    snap_name: &str,
) {
    if let Some(change) = state.get(snap_name) {
        change.cancellation.cancel();
        coordinator.cancel(change.operation_token);
    }
}

pub(super) fn abandon_all_apply_state(
    state: &mut BTreeMap<String, PendingChange>,
    coordinator: &OperationCoordinator,
) {
    for (_, change) in std::mem::take(state) {
        coordinator.abandon(change.operation_token);
        change.cancellation.cancel();
    }
}

const ENGINE_KEY: &str = "engine";
const AUTOMATIC_ENGINE: &str = "auto";

impl BackendUi {
    pub(super) fn apply_state_view(&self, snap_name: &str) -> Option<ApplyingView> {
        self.apply_state
            .borrow()
            .get(snap_name)
            .map(|change| ApplyingView {
                key: change.key.clone(),
                value: change.value.clone(),
                progress: change.progress().to_owned(),
            })
    }

    /// A row's widget reports the user's change here; it applies once the
    /// widget's own signal has returned, since applying rebuilds the page.
    pub(super) fn request_change(self: &Rc<Self>, snap_name: &str, key: &str, value: ConfigValue) {
        let ui = Rc::downgrade(self);
        let (snap_name, key) = (snap_name.to_owned(), key.to_owned());
        glib::idle_add_local_once(move || {
            if let Some(ui) = ui.upgrade() {
                ui.apply_change(&snap_name, &key, value);
            }
        });
    }

    /// Applies one change the user made: the polkit prompt is the only
    /// question. A change that cannot start puts the row back.
    fn apply_change(self: &Rc<Self>, snap_name: &str, key: &str, value: ConfigValue) {
        let Some(page) = self.controller.page(snap_name) else {
            return;
        };
        if self.apply_state.borrow().contains_key(snap_name) {
            self.rebuild_backend_page(snap_name);
            return;
        }
        let preview = match prepare_change(&page, key, value.clone()) {
            Ok(preview) => preview,
            Err(PrepareApplyError::NoChanges) => return,
            Err(PrepareApplyError::Invalid(issues)) => {
                self.rebuild_backend_page(snap_name);
                self.overlay
                    .add_toast(crate::ui::error_toast(&validation_issue_summary(&issues)));
                return;
            }
        };
        self.start_apply(snap_name, key, value, preview);
    }

    /// The notice that no model fits offers the way out: the engine the
    /// machine can run. It applies like any change, as the engine row's
    /// `auto`, and the row stays on the page for the progress.
    pub(super) fn request_automatic_engine(self: &Rc<Self>, snap_name: &str) {
        let ui = Rc::downgrade(self);
        let snap_name = snap_name.to_owned();
        glib::idle_add_local_once(move || {
            if let Some(ui) = ui.upgrade() {
                ui.apply_automatic_engine(&snap_name);
            }
        });
    }

    fn apply_automatic_engine(self: &Rc<Self>, snap_name: &str) {
        let Some(page) = self.controller.page(snap_name) else {
            return;
        };
        if self.apply_state.borrow().contains_key(snap_name) {
            return;
        }
        let value = ConfigValue::Text(AUTOMATIC_ENGINE.to_owned());
        let Ok(change) = StagedChange::new(ENGINE_KEY, ConfigValue::Null, value.clone()) else {
            return;
        };
        let identity = page.snapshot().map_or_else(
            || page.identity().clone(),
            |snapshot| snapshot.identity().clone(),
        );
        let Ok(preview) = ApplyPreview::new(identity, vec![change]) else {
            return;
        };
        self.start_apply(snap_name, ENGINE_KEY, value, preview);
    }

    fn start_apply(
        self: &Rc<Self>,
        snap_name: &str,
        key: &str,
        value: ConfigValue,
        preview: ApplyPreview,
    ) {
        let Ok(operation) = self
            .operation_coordinator
            .begin(OperationKind::BackendApply)
        else {
            self.rebuild_backend_page(snap_name);
            self.overlay.add_toast(adw::Toast::new(&gettextrs::gettext(
                "Wait for the current change to finish.",
            )));
            return;
        };
        let focus = self.backend_focus(snap_name).map(|focus| BackendFocus {
            entry: None,
            ..focus
        });
        self.apply_state.borrow_mut().insert(
            snap_name.to_owned(),
            PendingChange {
                key: key.to_owned(),
                value,
                operation_token: operation.token(),
                cancellation: operation.cancellation(),
                progress_message: gettextrs::gettext("Applying and restarting the model…"),
                progress_detail: None,
                focus,
            },
        );
        self.rebuild_backend_page(snap_name);
        self.render_models();
        self.run_apply(preview, operation.token(), operation.cancellation());
    }

    fn run_apply(
        self: &Rc<Self>,
        preview: ApplyPreview,
        operation_token: u64,
        cancellation: CancellationToken,
    ) {
        let snap_name = preview.backend().provider().to_owned();
        let Some(repository) = self.controller.repository().cloned() else {
            self.operation_coordinator.abandon(operation_token);
            self.apply_state.borrow_mut().remove(&snap_name);
            self.rebuild_backend_page(&snap_name);
            self.render_models();
            return;
        };
        let runtime = Rc::clone(&self.runtime);
        let watching = CancellationToken::new();
        self.watch_apply_progress(&snap_name, watching.clone());
        let coordinator = self.operation_coordinator.clone();
        let ui = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let result = execute_backend_apply(
                &preview,
                runtime.as_ref(),
                repository.as_ref(),
                cancellation,
            )
            .await;
            watching.cancel();
            coordinator.complete(operation_token);
            if let Some(ui) = ui.upgrade() {
                ui.complete_apply(result, &snap_name);
            }
        });
    }

    /// Polls snapd about once a second while the apply runs, over the socket
    /// and as the user, so the row says what the apply is waiting on: a model
    /// download above all, which can take minutes.
    fn watch_apply_progress(self: &Rc<Self>, snap_name: &str, watching: CancellationToken) {
        let ui = Rc::downgrade(self);
        let runtime = Rc::clone(&self.runtime);
        let snap_name = snap_name.to_owned();
        glib::spawn_future_local(async move {
            while !watching.is_cancelled() {
                let progress = runtime.apply_progress(&snap_name, watching.clone()).await;
                if watching.is_cancelled() {
                    break;
                }
                let Some(ui) = ui.upgrade() else {
                    break;
                };
                ui.show_apply_progress(&snap_name, progress.as_ref().map(apply_progress_text));
                drop(ui);
                glib::timeout_future(APPLY_PROGRESS_INTERVAL).await;
            }
        });
    }

    /// Updates the changed row in place: rebuilding the page every second
    /// would reset its scroll and focus.
    fn show_apply_progress(&self, snap_name: &str, detail: Option<String>) {
        let (key, text) = {
            let mut states = self.apply_state.borrow_mut();
            let Some(change) = states.get_mut(snap_name) else {
                return;
            };
            if change.progress_detail == detail {
                return;
            }
            change.progress_detail = detail;
            (change.key.clone(), change.progress().to_owned())
        };
        if self.shown_backend().as_deref() != Some(snap_name) {
            return;
        }
        let Some(row) =
            find_named_descendant(self.backend_page.upcast_ref(), &setting_widget_name(&key))
                .or_else(|| find_named_descendant(self.backend_page.upcast_ref(), ENGINE_RECOVERY))
        else {
            return;
        };
        match row.downcast::<adw::ActionRow>() {
            Ok(row) => row.set_subtitle(&escape_markup(&text)),
            Err(row) => {
                if let Some(label) = find_named_descendant(&row, APPLY_PROGRESS)
                    .and_then(|label| label.downcast::<gtk::Label>().ok())
                {
                    label.set_label(&text);
                }
            }
        }
    }

    /// The change is over: the row shows what the model read back. Only a
    /// change that did not take is announced, in a toast naming the setting
    /// whose Details button opens the full report.
    fn complete_apply(
        self: &Rc<Self>,
        result: Result<ApplySuccess, ApplyFailure>,
        snap_name: &str,
    ) {
        let Some(change) = self.apply_state.borrow_mut().remove(snap_name) else {
            return;
        };
        let Some(page) = self.controller.page(snap_name) else {
            self.render_models();
            return;
        };
        let setting = page
            .rows()
            .iter()
            .find(|row| row.key() == change.key)
            .map_or_else(
                || change.key.clone(),
                |row| row.metadata().title().to_owned(),
            );
        let (snapshot, notice) = apply_report(result);
        match snapshot {
            Some(snapshot) => self.controller.apply_readback(snap_name, snapshot),
            None => self.rebuild_backend_page(snap_name),
        }
        if let (Some(focus), true) = (
            change.focus,
            self.shown_backend().as_deref() == Some(snap_name),
        ) {
            self.restore_backend_focus(&focus);
        }
        self.render_models();
        if let Some(notice) = notice {
            self.present_apply_notice(&setting, notice);
        }
    }

    fn present_apply_notice(&self, setting: &str, notice: ApplyNotice) {
        let frame = if notice.failed {
            // TRANSLATORS: {setting} is a setting's name on Model Settings, such as "Unload when idle (seconds)".
            gettextrs::gettext("Changing “{setting}” failed")
        } else {
            // TRANSLATORS: {setting} is a setting's name on Model Settings, such as "Unload when idle (seconds)".
            gettextrs::gettext("Changing “{setting}” could not be confirmed")
        };
        let heading = frame.replace("{setting}", setting);
        self.toast_report(heading, notice.summary, notice.details);
    }
}

/// What the error report says about a change that did not take.
struct ApplyNotice {
    /// Failed, rather than not confirmed either way.
    failed: bool,
    summary: String,
    details: String,
}

impl ApplyNotice {
    #[expect(
        clippy::unnecessary_wraps,
        reason = "convenience constructor returning Option<ApplyNotice> for apply_report"
    )]
    fn failed(summary: String, details: String) -> Option<Self> {
        Some(Self {
            failed: true,
            summary,
            details,
        })
    }

    #[expect(
        clippy::unnecessary_wraps,
        reason = "convenience constructor returning Option<ApplyNotice> for apply_report"
    )]
    fn unconfirmed(summary: String, details: String) -> Option<Self> {
        Some(Self {
            failed: false,
            summary,
            details,
        })
    }
}

/// The state an apply leaves to show, when it read one back, and what to
/// report about it: nothing for a success or a dismissed prompt.
fn apply_report(
    result: Result<ApplySuccess, ApplyFailure>,
) -> (
    Option<myna_control::domain::BackendSnapshot>,
    Option<ApplyNotice>,
) {
    match result {
        Ok(success) => (Some(success.snapshot().clone()), None),
        Err(ApplyFailure::CancelledExecution) => (None, None),
        Err(ApplyFailure::Busy { summary }) => (
            None,
            ApplyNotice::failed(
                gettextrs::gettext("Myna is still updating the model. Try again in a moment."),
                diagnostics::redact_text(&summary),
            ),
        ),
        Err(ApplyFailure::ReadBackMismatch {
            snapshot,
            mismatches,
        }) => (
            Some(*snapshot),
            ApplyNotice::failed(
                gettextrs::gettext("The model kept a different value than the one you chose."),
                diagnostics::redact_text(&mismatch_summary(&mismatches)),
            ),
        ),
        Err(ApplyFailure::RestartReadiness { snapshot, message }) => (
            Some(*snapshot),
            ApplyNotice::failed(
                gettextrs::gettext("The setting was saved, but the model did not start again."),
                diagnostics::redact_text(&message),
            ),
        ),
        Err(ApplyFailure::ReadBackUnavailable { snapshot, errors }) => (
            Some(*snapshot),
            ApplyNotice::unconfirmed(
                gettextrs::gettext("The setting was changed, but it could not be read back."),
                read_back_failure_details(&errors),
            ),
        ),
        Err(ApplyFailure::VerificationCancelled { snapshot, .. }) => (
            Some(*snapshot),
            ApplyNotice::unconfirmed(
                gettextrs::gettext("The setting was changed, but reading it back was interrupted."),
                String::new(),
            ),
        ),
        Err(ApplyFailure::PartialExecution {
            snapshot,
            commands,
            failure,
        }) => {
            let details = partial_execution_details(&failure, &commands, &snapshot);
            (
                Some(*snapshot),
                ApplyNotice::failed(system_failure_summary(&failure), details),
            )
        }
        Err(ApplyFailure::AuthorizationDenied { details }) => (
            None,
            ApplyNotice::failed(
                gettextrs::gettext("The system did not allow the change."),
                privileged_failure_details(&details),
            ),
        ),
        Err(ApplyFailure::ValuesRejected { details }) => (
            None,
            ApplyNotice::failed(
                gettextrs::gettext("The model rejected the value."),
                privileged_failure_details(&details),
            ),
        ),
        Err(ApplyFailure::Execution { details }) => (
            None,
            ApplyNotice::failed(
                gettextrs::gettext("The change could not be made."),
                privileged_failure_details(&details),
            ),
        ),
    }
}

/// What went wrong with an install: the cause `runtime` names, if any.
pub(crate) fn install_failure_summary(
    runtime: &dyn myna_control::runtime::PackageRuntime,
    error: &myna_control::ports::SystemConfiguratorError,
) -> String {
    runtime
        .install_failure_cause(error)
        .unwrap_or_else(|| system_failure_summary(error))
}

pub(crate) fn system_failure_summary(
    error: &myna_control::ports::SystemConfiguratorError,
) -> String {
    match error {
        myna_control::ports::SystemConfiguratorError::Cancelled => {
            gettextrs::gettext("The change was interrupted after it started.")
        }
        myna_control::ports::SystemConfiguratorError::AuthorizationDenied { .. } => {
            gettextrs::gettext("The system did not allow the change.")
        }
        myna_control::ports::SystemConfiguratorError::ValuesRejected { .. } => {
            gettextrs::gettext("The model rejected the value.")
        }
        myna_control::ports::SystemConfiguratorError::Execution { .. } => {
            gettextrs::gettext("The change could not be made.")
        }
    }
}

fn privileged_failure_details(details: &myna_control::backend_apply::PrivilegedFailure) -> String {
    failure_details(Some(details.step()), details.message())
}

/// Redact-and-format the full details dialog body for a partial-execution
/// apply failure. Includes the completed commands (executable + argv + exit
/// status + stderr), the underlying error, and the reconciliation snapshot
/// from the post-failure read-back.
fn partial_execution_details(
    error: &myna_control::ports::SystemConfiguratorError,
    commands: &[myna_control::domain::CommandResult],
    snapshot: &myna_control::domain::BackendSnapshot,
) -> String {
    use std::fmt::Write as _;
    let mut out = String::new();
    out.push_str(&gettextrs::gettext(
        "Some operations completed before the apply failed.\n",
    ));
    out.push('\n');
    if commands.is_empty() {
        out.push_str(&gettextrs::gettext("No privileged operations completed.\n"));
    } else {
        out.push_str(&gettextrs::gettext("Completed operations:\n"));
        for result in commands {
            out.push_str("  ");
            out.push_str(&diagnostics::redact_text(result.executable()));
            for arg in result.arguments() {
                out.push(' ');
                out.push_str(&diagnostics::redact_text(arg));
            }
            let _written = writeln!(
                out,
                "\n    {} {}",
                gettextrs::gettext("Exit status:"),
                result
                    .exit_status()
                    .map_or_else(|| "-".to_owned(), |code| code.to_string()),
            );
            if !result.stderr().trim().is_empty() {
                let _written = writeln!(
                    out,
                    "    {}\n    {}",
                    gettextrs::gettext("Standard error:"),
                    diagnostics::redact_text(result.stderr()).replace('\n', "\n    "),
                );
            }
        }
    }
    out.push('\n');
    out.push_str(&gettextrs::gettext("Failure:\n"));
    out.push_str(&system_error_details(error));
    out.push('\n');
    out.push('\n');
    out.push_str(&gettextrs::gettext("Reconciliation read-back:\n"));
    out.push_str(&backend_snapshot_reconciliation_summary(snapshot));
    out
}

/// Compact per-snapshot reconciliation summary: service state, entrypoints,
/// and the surface errors that survived post-failure discovery. Every value
/// is redacted with [`diagnostics::redact_text`].
fn backend_snapshot_reconciliation_summary(
    snapshot: &myna_control::domain::BackendSnapshot,
) -> String {
    use std::fmt::Write as _;
    let mut out = String::new();
    let _written = writeln!(
        out,
        "  {} {}",
        gettextrs::gettext("Model:"),
        diagnostics::redact_text(snapshot.identity().provider()),
    );
    if let Some(status) = snapshot.status() {
        let services = status.services();
        if services.is_empty() {
            let _written = writeln!(out, "  {}", gettextrs::gettext("Services: none"));
        } else {
            let _written = writeln!(out, "  {}", gettextrs::gettext("Services:"));
            for service in services {
                let _written = writeln!(
                    out,
                    "    {} {}",
                    diagnostics::redact_text(service.name()),
                    diagnostics::redact_text(&service_state_label(service.state())),
                );
            }
        }
    } else {
        let _written = writeln!(out, "  {}", gettextrs::gettext("Status: unavailable"));
    }
    let errors = snapshot.errors();
    if !errors.is_empty() {
        let _written = writeln!(
            out,
            "  {}",
            gettextrs::gettext("Post-failure surface errors:"),
        );
        for (surface, error) in errors {
            let _written = writeln!(
                out,
                "    {}: {}",
                diagnostic_surface_label(*surface),
                diagnostics::redact_text(error.message()),
            );
        }
    }
    out
}

pub(crate) fn apply_progress_text(progress: &ApplyProgress) -> String {
    match progress {
        ApplyProgress::Download { name, done, total } => {
            // TRANSLATORS: {name} is the model part or snap being downloaded, such as "model-small"; {done} and {total} are sizes such as "210.0 MB".
            let frame = gettextrs::gettext("Downloading {name}: {done} of {total}");
            frame
                .replace("{done}", &glib::format_size(*done))
                .replace("{total}", &glib::format_size(*total))
                .replace("{name}", name)
        }
        ApplyProgress::Change { summary } => summary.clone(),
    }
}

fn read_back_failure_details(errors: &[myna_control::domain::BackendSurfaceError]) -> String {
    if errors.is_empty() {
        return gettextrs::gettext("Persisted values could not be read.");
    }
    errors
        .iter()
        .map(problem_from_surface_error)
        .collect::<Vec<_>>()
        .join("\n")
}

fn validation_issue_summary(issues: &[ValidationIssue]) -> String {
    issues
        .iter()
        .map(|issue| format!("{}: {}", issue.title(), issue.message()))
        .collect::<Vec<_>>()
        .join(" · ")
}

fn mismatch_summary(mismatches: &[myna_control::backend_apply::ReadBackMismatch]) -> String {
    mismatches
        .iter()
        .map(|mismatch| {
            let actual = mismatch
                .actual()
                .map_or_else(|| gettextrs::gettext("missing"), config_value_display);
            // TRANSLATORS: {key} is a setting's key, such as "streaming"; {requested} and {actual} are its values.
            let frame = gettextrs::gettext("{key}: asked for {requested}, read back {actual}");
            frame
                .replace("{key}", mismatch.key())
                .replace("{requested}", &config_value_display(mismatch.requested()))
                .replace("{actual}", &actual)
        })
        .collect::<Vec<_>>()
        .join(" · ")
}

#[cfg(test)]
pub(super) mod snap_tests;
