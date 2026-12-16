//! Model-setting apply lifecycle, progress polling, and failure reporting.

use std::collections::BTreeMap;
use std::rc::Rc;

use gtk::glib;
use gtk4 as gtk;
use libadwaita as adw;
use libadwaita::prelude::*;

use crate::backend_apply::{
    ApplyFailure, ApplyPreview, ApplySuccess, PrepareApplyError, ValidationIssue,
    execute_backend_apply, prepare_change,
};
use crate::command::CancellationToken;
use crate::diagnostics;
use crate::domain::ConfigValue;
use crate::markup::escape_markup;
use crate::operation_gate::{OperationCoordinator, OperationKind};
use crate::snap_changes::ApplyProgress;

use super::BackendUi;
use super::diagnostics::{
    diagnostic_surface_label, problem_from_surface_error, service_state_label,
};
use super::page::{
    APPLY_PROGRESS, APPLY_PROGRESS_INTERVAL, BackendFocus, config_value_display,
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
                    .add_toast(adw::Toast::new(&escape_markup(&validation_issue_summary(
                        &issues,
                    ))));
                return;
            }
        };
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
        let snap_name = preview.backend().snap_name().to_owned();
        let Some(repository) = self.controller.repository().cloned() else {
            self.operation_coordinator.abandon(operation_token);
            self.apply_state.borrow_mut().remove(&snap_name);
            self.rebuild_backend_page(&snap_name);
            self.render_models();
            return;
        };
        let configurator = Rc::clone(&self.configurator);
        let watching = CancellationToken::new();
        self.watch_apply_progress(&snap_name, watching.clone());
        let coordinator = self.operation_coordinator.clone();
        let ui = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let result = execute_backend_apply(
                &preview,
                configurator.as_ref(),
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
        let configurator = Rc::clone(&self.configurator);
        let snap_name = snap_name.to_owned();
        glib::spawn_future_local(async move {
            while !watching.is_cancelled() {
                let progress = configurator
                    .apply_progress(&snap_name, watching.clone())
                    .await;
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
) -> (Option<crate::domain::BackendSnapshot>, Option<ApplyNotice>) {
    match result {
        Ok(success) => (Some(success.snapshot().clone()), None),
        Err(ApplyFailure::CancelledExecution) => (None, None),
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

pub(crate) fn system_failure_summary(error: &crate::ports::SystemConfiguratorError) -> String {
    match error {
        crate::ports::SystemConfiguratorError::Cancelled => {
            gettextrs::gettext("The change was interrupted after it started.")
        }
        crate::ports::SystemConfiguratorError::AuthorizationDenied { .. } => {
            gettextrs::gettext("The system did not allow the change.")
        }
        crate::ports::SystemConfiguratorError::ValuesRejected { .. } => {
            gettextrs::gettext("The model rejected the value.")
        }
        crate::ports::SystemConfiguratorError::Execution { .. } => {
            gettextrs::gettext("The change could not be made.")
        }
    }
}

fn privileged_failure_details(details: &crate::backend_apply::PrivilegedFailure) -> String {
    failure_details(Some(details.step()), details.message())
}

pub(crate) fn system_error_details(error: &crate::ports::SystemConfiguratorError) -> String {
    let message = match error {
        crate::ports::SystemConfiguratorError::Cancelled => {
            "privileged configuration was cancelled"
        }
        crate::ports::SystemConfiguratorError::AuthorizationDenied { message, .. }
        | crate::ports::SystemConfiguratorError::ValuesRejected { message, .. }
        | crate::ports::SystemConfiguratorError::Execution { message, .. } => message,
    };
    failure_details(error.step(), message)
}

/// Name the failed step as what it was, a command, a snapd request or a
/// D-Bus call, then the message. Every field but the request and the call
/// flows through [`diagnostics::redact_text`].
fn failure_details(step: Option<&crate::ports::FailedStep>, message: &str) -> String {
    let mut out = String::new();
    match step {
        Some(crate::ports::FailedStep::Command {
            executable,
            arguments,
            exit_status,
            stderr,
        }) => {
            out.push_str(&gettextrs::gettext("Executable:"));
            out.push(' ');
            out.push_str(&diagnostics::redact_text(executable));
            out.push('\n');
            out.push_str(&gettextrs::gettext("Arguments:"));
            if arguments.is_empty() {
                out.push_str(" -");
            }
            for argument in arguments {
                out.push(' ');
                out.push_str(&diagnostics::redact_text(argument));
            }
            out.push('\n');
            out.push_str(&gettextrs::gettext("Exit status:"));
            out.push(' ');
            match exit_status {
                Some(code) => out.push_str(&code.to_string()),
                None => out.push('-'),
            }
            out.push('\n');
            if !stderr.trim().is_empty() && stderr.trim() != message.trim() {
                out.push_str(&gettextrs::gettext("Standard error:"));
                out.push('\n');
                out.push_str(&diagnostics::redact_text(stderr));
                out.push('\n');
            }
        }
        Some(crate::ports::FailedStep::Snapd {
            request,
            http_status,
        }) => {
            out.push_str(&gettextrs::gettext("Request:"));
            out.push(' ');
            // Built from API paths and snap names: nothing private.
            out.push_str(request);
            out.push('\n');
            if let Some(status) = http_status {
                out.push_str(&gettextrs::gettext("HTTP status:"));
                out.push(' ');
                out.push_str(&status.to_string());
                out.push('\n');
            }
        }
        Some(crate::ports::FailedStep::DBus { call }) => {
            out.push_str(&gettextrs::gettext("D-Bus call:"));
            out.push(' ');
            out.push_str(call);
            out.push('\n');
        }
        Some(crate::ports::FailedStep::Setting { key }) => {
            out.push_str(&gettextrs::gettext("Setting:"));
            out.push(' ');
            out.push_str(key);
            out.push('\n');
        }
        None => {}
    }
    let message = diagnostics::redact_text(message);
    out.push_str(&gettextrs::gettext("Message:"));
    out.push(if message.contains('\n') { '\n' } else { ' ' });
    out.push_str(&message);
    out
}

/// Redact-and-format the full details dialog body for a partial-execution
/// apply failure. Includes the completed commands (executable + argv + exit
/// status + stderr), the underlying error, and the reconciliation snapshot
/// from the post-failure read-back.
fn partial_execution_details(
    error: &crate::ports::SystemConfiguratorError,
    commands: &[crate::domain::CommandResult],
    snapshot: &crate::domain::BackendSnapshot,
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
fn backend_snapshot_reconciliation_summary(snapshot: &crate::domain::BackendSnapshot) -> String {
    use std::fmt::Write as _;
    let mut out = String::new();
    let _written = writeln!(
        out,
        "  {} {}",
        gettextrs::gettext("Model:"),
        diagnostics::redact_text(snapshot.identity().snap_name()),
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

fn read_back_failure_details(errors: &[crate::domain::BackendSurfaceError]) -> String {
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

fn mismatch_summary(mismatches: &[crate::backend_apply::ReadBackMismatch]) -> String {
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
pub(super) mod tests {
    use super::super::page::descendants;
    use super::super::tests::*;
    use super::super::*;
    use super::*;
    use crate::domain::BackendIdentity;
    #[test]
    fn readback_failure_details_are_complete_copyable_and_privacy_safe() {
        let errors = [
            crate::domain::BackendSurfaceError::new(
                crate::domain::BackendSurface::ModelctlConfig,
                "command exited with status 1: no such key",
                "private config output",
            ),
            crate::domain::BackendSurfaceError::new(
                crate::domain::BackendSurface::Models,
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
        let mut snapshot = crate::domain::BackendSnapshot::empty(BackendIdentity::new(
            "myna-parakeet",
            "provider",
        ));
        snapshot.add_error(crate::domain::BackendSurfaceError::new(
            crate::domain::BackendSurface::Engines,
            "command exited with status 1: permission denied",
            "",
        ));

        let summary = backend_snapshot_reconciliation_summary(&snapshot);
        assert!(
            summary
                .contains("    Available engines: command exited with status 1: permission denied"),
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

    fn parakeet_snapshot() -> crate::domain::BackendSnapshot {
        crate::domain::BackendSnapshot::empty(BackendIdentity::new("myna-parakeet", "provider"))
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
            errors: vec![crate::domain::BackendSurfaceError::new(
                crate::domain::BackendSurface::ModelctlConfig,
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
            failure: Box::new(crate::ports::SystemConfiguratorError::Cancelled),
        }));
        assert!(snapshot.is_some());
        assert_eq!(
            notice.expect("reported").summary,
            "The change was interrupted after it started."
        );
    }

    struct ApplyMachine {
        configuration: RefCell<BTreeMap<String, String>>,
        model: RefCell<String>,
        refusal: RefCell<Option<crate::ports::SystemConfiguratorError>>,
        held: std::cell::Cell<bool>,
        /// Unset, a `set` runs but the value does not stick.
        keeping: std::cell::Cell<bool>,
        plans: RefCell<Vec<Vec<Vec<String>>>>,
    }

    impl ApplyMachine {
        fn new() -> Self {
            Self {
                configuration: RefCell::new(
                    include_str!("../../tests/fixtures/modelctl-get.txt")
                        .lines()
                        .filter_map(|line| line.split_once(": "))
                        .map(|(key, value)| (key.to_owned(), value.to_owned()))
                        .collect(),
                ),
                model: RefCell::new("small".to_owned()),
                refusal: RefCell::new(None),
                held: std::cell::Cell::new(false),
                keeping: std::cell::Cell::new(true),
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
        ) -> Result<ConnectionSnapshot, crate::domain::BackendSurfaceError> {
            self.refresh(cancellation).await
        }

        async fn read_snapshot(
            &self,
            backend: &BackendIdentity,
            _cancellation: CancellationToken,
        ) -> crate::domain::BackendSnapshot {
            let mut snapshot = crate::domain::BackendSnapshot::empty(
                backend.clone().with_modelctl_app("myna-parakeet.modelctl"),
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
            snapshot.set_modelctl_config(
                crate::domain::parse_modelctl_config(&configuration).expect("modelctl parse"),
            );
            snapshot.set_status(
                crate::domain::parse_status(include_str!(
                    "../../tests/fixtures/modelctl-status.json"
                ))
                .expect("status parse"),
            );
            snapshot.set_models(
                crate::domain::parse_model_options(&format!(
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
        ) -> Result<ConnectionSnapshot, crate::domain::BackendSurfaceError> {
            Ok(wired(PARAKEET_CONNECTED))
        }
    }

    #[async_trait::async_trait(?Send)]
    impl SystemConfigurator for ApplyMachine {
        async fn user_daemons_enabled(
            &self,
            _cancellation: CancellationToken,
        ) -> Result<bool, String> {
            Ok(true)
        }

        async fn set_up(
            &self,
            _plan: &crate::ports::SetUpPlan,
            _cancellation: CancellationToken,
        ) -> Result<(), crate::ports::SystemConfiguratorError> {
            unreachable!("the settings window never sets up")
        }

        async fn install_snap(
            &self,
            _snap: &str,
            _cancellation: CancellationToken,
        ) -> Result<Option<String>, crate::ports::SystemConfiguratorError> {
            unreachable!("Model Settings never installs a snap")
        }

        async fn snap_change(
            &self,
            _change_id: &str,
            _cancellation: CancellationToken,
        ) -> Result<crate::snap_changes::ChangeInProgress, String> {
            unreachable!("Model Settings never follows an install")
        }

        async fn execute_backend_switch(
            &self,
            _plan: &crate::active_backend::SwitchPlan,
            _cancellation: CancellationToken,
        ) -> Result<Vec<crate::domain::CommandResult>, crate::ports::SystemConfiguratorFailure>
        {
            unreachable!("Model Settings never switches models")
        }

        async fn restart_myna(
            &self,
            _cancellation: CancellationToken,
        ) -> Result<(), crate::ports::SystemConfiguratorError> {
            unreachable!("Model Settings never restarts Myna")
        }

        async fn apply_backend_config(
            &self,
            preview: &ApplyPreview,
            _cancellation: CancellationToken,
        ) -> Result<Vec<crate::domain::CommandResult>, crate::ports::SystemConfiguratorFailure>
        {
            self.plans.borrow_mut().push(
                preview
                    .operations()
                    .iter()
                    .map(|operation| operation.arguments().to_vec())
                    .collect(),
            );
            while self.held.get() {
                glib::timeout_future(std::time::Duration::from_millis(5)).await;
            }
            if let Some(error) = self.refusal.borrow_mut().take() {
                return Err(crate::ports::SystemConfiguratorFailure::new(
                    Vec::new(),
                    error,
                ));
            }
            let mut results = Vec::new();
            for operation in preview.operations() {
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
                    _ => {}
                }
                results.push(crate::domain::CommandResult::new(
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
    fn applying_ui() -> (Rc<BackendUi>, Rc<ApplyMachine>, adw::Window) {
        applying_ui_of_height(600)
    }

    fn applying_ui_of_height(height: i32) -> (Rc<BackendUi>, Rc<ApplyMachine>, adw::Window) {
        ui::register_resources();
        let machine = Rc::new(ApplyMachine::new());
        let repo = Rc::clone(&machine);
        let configurator = Rc::clone(&machine);
        let controller = BackendController::new(repo);
        let TestUi { ui, view_stack } = test_ui_ports(controller, Vec::new(), configurator);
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
            *machine.refusal.borrow_mut() =
                Some(crate::ports::SystemConfiguratorError::authorization_denied(
                    "pkexec",
                    Vec::new(),
                    Some(127),
                    "Not authorized",
                ));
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
            *machine.refusal.borrow_mut() = Some(crate::ports::SystemConfiguratorError::Cancelled);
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
}
