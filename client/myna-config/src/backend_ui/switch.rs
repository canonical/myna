//! Backend switching, active-model selection, and switch reporting.

use std::rc::Rc;

use gtk::glib;
use gtk4 as gtk;

use crate::ui;
use myna_control::active_backend::{
    PrepareSwitchError, SwitchNotice, SwitchOutcome, execute_switch,
};
use myna_control::diagnostics;
use myna_control::domain::{ActiveBackendState, BackendIdentity, ConnectionSnapshot};
use myna_control::model_family::{
    better_model_hint, installing_hint, is_recommended, model_family, recommendation_label,
    recommended_first,
};
use myna_control::runtime::RuntimeKind;

use super::apply::system_error_details;
use super::catalog::{AskRemove, ModelInstall};
use super::{BackendUi, Role};

impl BackendUi {
    /// Choosing a model is the go-ahead: snapd's own authorization prompt is
    /// the only question asked.
    /// Connect `selected` beside the models connected, as Myna's model or
    /// only for the setups naming it (`role`).
    pub(crate) fn begin_backend_switch(self: &Rc<Self>, selected: BackendIdentity, role: Role) {
        self.switch_then(selected, role, |_| {});
    }

    /// The same, running `then` only once the switch has taken.
    pub(super) fn switch_then(
        self: &Rc<Self>,
        selected: BackendIdentity,
        role: Role,
        then: impl FnOnce(&Rc<Self>) + 'static,
    ) {
        if self.installing(&selected).is_some() {
            self.render_models();
            return;
        }
        if role == Role::Beside {
            self.pin_myna_model();
        }
        let request = match self.active_backend.begin(selected) {
            Ok(request) => request,
            Err(PrepareSwitchError::BackendUnavailable(_)) => {
                self.render_models();
                self.overlay.add_toast(ui::error_toast(&gettextrs::gettext(
                    "This model is no longer installed.",
                )));
                self.trigger_discovery();
                return;
            }
            Err(PrepareSwitchError::Busy) => {
                self.render_models();
                return;
            }
        };
        self.render_models();
        self.run_backend_switch(request, role, then);
    }

    /// Myna's model, as stored.
    pub(crate) fn myna_model(&self) -> Option<String> {
        self.store
            .borrow()
            .as_ref()
            .and_then(myna_settings::graphs::speech_model_in)
    }

    pub(super) fn set_myna_model(&self, snap: &str) {
        if let Some(store) = self.store.borrow().as_ref()
            && let Err(e) = myna_settings::graphs::set_speech_model_in(store, snap)
        {
            glib::g_warning!(crate::LOG_DOMAIN, "speech model not stored: {e}");
        }
    }

    /// Before a second model is connected, store the one connected as
    /// Myna's: unstored, setups naming none would not know which to use.
    pub(super) fn pin_myna_model(&self) {
        if self.myna_model().is_some() {
            return;
        }
        if let ActiveBackendState::Connected(active) = self.active_backend.snapshot().active_state()
        {
            self.set_myna_model(active.provider());
        }
    }

    #[expect(
        clippy::needless_pass_by_value,
        reason = "takes ownership of SwitchRequest token for async switch lifecycle"
    )]
    fn run_backend_switch(
        self: &Rc<Self>,
        request: myna_control::active_backend::SwitchRequest,
        role: Role,
        then: impl FnOnce(&Rc<Self>) + 'static,
    ) {
        let Some(repository) = self.controller.repository().cloned() else {
            self.active_backend.abandon();
            self.render_models();
            return;
        };
        let runtime = Rc::clone(&self.runtime);
        let operation_token = request.operation_token();
        let cancellation = request.cancellation();
        let plan = request.plan().clone();
        let coordinator = self.operation_coordinator.clone();
        let ui = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let outcome =
                execute_switch(&plan, runtime.as_ref(), repository.as_ref(), cancellation).await;
            coordinator.complete(operation_token);
            if let Some(why) = switch_failure_log(&outcome) {
                glib::g_message!(
                    crate::LOG_DOMAIN,
                    "switch to {}: {}",
                    plan.selected().provider(),
                    why
                );
            }
            if let Some(ui) = ui.upgrade() {
                let taken = matches!(
                    outcome,
                    SwitchOutcome::Applied { .. } | SwitchOutcome::Noop { .. }
                );
                if taken && role == Role::Myna {
                    ui.set_myna_model(plan.selected().provider());
                }
                if ui.active_backend.complete(operation_token, outcome.clone()) {
                    if let Some(snapshot) = outcome.final_snapshot() {
                        let preferred = ui.myna_model();
                        ui.active_backend
                            .set_snapshot(snapshot.clone().prefer(preferred.as_deref()));
                    }
                    ui.render_models();
                    ui.present_switch_outcome(plan.selected(), &outcome);
                    ui.trigger_discovery();
                    if taken {
                        then(&ui);
                    }
                }
            }
        });
    }

    /// Only a switch that did not take is announced: a toast naming the
    /// model, whose Details button opens the full report.
    fn present_switch_outcome(&self, target: &BackendIdentity, outcome: &SwitchOutcome) {
        let model = model_family(target.provider()).name;
        let heading = match outcome.notice() {
            SwitchNotice::None => return,
            SwitchNotice::Failed => gettextrs::gettext("Changing to {model} failed"),
            SwitchNotice::Unconfirmed => {
                gettextrs::gettext("Changing to {model} could not be confirmed")
            }
        }
        .replace("{model}", &model);
        let (summary, details) = switch_report(outcome);
        self.toast_report(heading, summary, details);
    }

    pub(super) fn sync_active_backend(self: &Rc<Self>) {
        if !self
            .active_backend
            .set_snapshot(self.controller.connection_snapshot())
        {
            return;
        }
        self.render_models();
        self.sync_backend_tab();
    }

    pub(super) fn sync_backend_streams(&self) {
        let Some(settings) = &self.client_settings else {
            return;
        };
        settings.set_backend_streams(self.dictation_model().map(|model| self.streams(&model)));
    }

    /// The model the dictation key runs on: its setup's own, else Myna's.
    fn dictation_model(&self) -> Option<String> {
        let own = self.store.borrow().as_ref().and_then(|store| {
            let setups = myna_settings::graphs::read(store);
            setups.active()?.model.provider.clone()
        });
        own.or_else(|| match self.active_backend.snapshot().active_state() {
            ActiveBackendState::Connected(identity) => Some(identity.provider().to_owned()),
            ActiveBackendState::Disconnected | ActiveBackendState::MultiplyConnected(_) => None,
        })
    }

    /// What `model` told the daemon, since one family's engines differ
    /// (Whisper on an NPU cannot stream); its family's default until it has.
    fn streams(&self, model: &str) -> bool {
        let features = self.features.borrow();
        let said = if let super::LiveFeatures::Followed(Some(features)) = &*features {
            features
                .speech
                .iter()
                .find(|speech| speech.provider == model)
                .and_then(|speech| speech.streaming)
        } else {
            None
        };
        said.unwrap_or_else(|| myna_core::streams_by_default(model))
    }
}

/// Why a switch did not take, in snapd's own words, for the journal: the
/// toast leaves them to its Details. None for one that did, or was
/// cancelled.
fn switch_failure_log(outcome: &SwitchOutcome) -> Option<String> {
    let why = match outcome {
        SwitchOutcome::Busy { change, .. } => format!("still busy with \"{change}\""),
        SwitchOutcome::Failed { error, .. } => error.to_string(),
        SwitchOutcome::Disagreed { .. } => "the connections do not match it".to_owned(),
        SwitchOutcome::StaleDiscovery { .. } => "the connections changed first".to_owned(),
        SwitchOutcome::FinalDiscoveryFailed { error, .. } => error.message().to_owned(),
        SwitchOutcome::Applied { .. }
        | SwitchOutcome::Noop { .. }
        | SwitchOutcome::Cancelled { .. } => return None,
    };
    Some(diagnostics::redact_text(&why))
}

/// A one-line reason and the copyable report for a switch that did not take.
/// Everything goes through [`diagnostics::redact_text`], so neither the home
/// directory nor a secret-looking value reaches the dialog.
fn switch_report(outcome: &SwitchOutcome) -> (String, String) {
    let mut details = String::new();
    let summary = match outcome {
        SwitchOutcome::Failed {
            error,
            discovery_error,
            completed,
            final_snapshot,
        } => {
            push_final_connections(
                &mut details,
                final_snapshot.as_ref(),
                discovery_error.as_ref(),
            );
            push_completed_operations(&mut details, completed);
            details.push_str(&gettextrs::gettext("Error:\n"));
            details.push_str(&system_error_details(error));
            gettextrs::gettext("The change could not be made.")
        }
        SwitchOutcome::Busy {
            change,
            final_snapshot,
        } => {
            push_final_connections(&mut details, Some(final_snapshot), None);
            details.push_str(&gettextrs::gettext("snapd is still working on:\n"));
            details.push_str(&diagnostics::redact_text(change));
            gettextrs::gettext(
                "The system is still installing or updating this model or Myna. Try again once it is done.",
            )
        }
        SwitchOutcome::Disagreed {
            completed,
            final_snapshot,
        } => {
            push_final_connections(&mut details, Some(final_snapshot), None);
            push_completed_operations(&mut details, completed);
            gettextrs::gettext("The change ran, but the connections do not match it.")
        }
        SwitchOutcome::StaleDiscovery { final_snapshot } => {
            push_final_connections(&mut details, Some(final_snapshot), None);
            gettextrs::gettext("The connections changed before the change could start. Try again.")
        }
        SwitchOutcome::FinalDiscoveryFailed { error, completed } => {
            push_completed_operations(&mut details, completed);
            details.push_str(&gettextrs::gettext("Discovery error:\n"));
            details.push_str(&diagnostics::redact_text(error.message()));
            gettextrs::gettext("The change ran, but the connections could not be read back.")
        }
        SwitchOutcome::Applied { .. }
        | SwitchOutcome::Noop { .. }
        | SwitchOutcome::Cancelled { .. } => String::new(),
    };
    (summary, details.trim_end().to_owned())
}

fn push_final_connections(
    out: &mut String,
    final_snapshot: Option<&ConnectionSnapshot>,
    discovery_error: Option<&myna_control::domain::BackendSurfaceError>,
) {
    use std::fmt::Write as _;
    match (final_snapshot, discovery_error) {
        (Some(snapshot), _) => {
            let _written = writeln!(
                out,
                "{} {}",
                gettextrs::gettext("Final connections:"),
                connection_state_summary(snapshot)
            );
        }
        (None, Some(discovery_error)) => {
            let _written = writeln!(
                out,
                "{} {}",
                gettextrs::gettext("Final connections could not be verified:"),
                diagnostics::redact_text(discovery_error.message())
            );
        }
        (None, None) => out.push_str(&gettextrs::gettext(
            "Final connections could not be verified.\n",
        )),
    }
    out.push('\n');
}

fn push_completed_operations(out: &mut String, completed: &[myna_control::domain::CommandResult]) {
    use std::fmt::Write as _;
    if completed.is_empty() {
        out.push_str(&gettextrs::gettext("No snapd operations completed.\n"));
        out.push('\n');
        return;
    }
    out.push_str(&gettextrs::gettext("Completed snapd operations:\n"));
    for result in completed {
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
    out.push('\n');
}

fn connection_state_summary(snapshot: &ConnectionSnapshot) -> String {
    match snapshot.active_state() {
        ActiveBackendState::Disconnected => gettextrs::gettext("no model connected"),
        ActiveBackendState::Connected(backend) => {
            format!(
                "{}: {}",
                gettextrs::gettext("connected"),
                diagnostics::redact_text(backend.provider())
            )
        }
        ActiveBackendState::MultiplyConnected(backends) => {
            let names = backends
                .iter()
                .map(|b| diagnostics::redact_text(b.provider()))
                .collect::<Vec<_>>()
                .join(", ");
            format!("{}: {}", gettextrs::gettext("several models"), names)
        }
    }
}

impl crate::processing_ui::ModelHub for BackendUi {
    fn choices(&self) -> Vec<crate::processing_ui::ModelChoice> {
        let snapshot = self.active_backend.snapshot();
        let found = self.recommendation();
        let recommended = found.and_then(|found| found.installed);
        // Not "best" while a better model is still to install: the hint
        // under the menu says so.
        let pill_for = found
            .filter(|found| found.better.is_none())
            .and_then(|found| found.installed);
        let chosen = self.active_backend.chosen();
        let switching_to = self.active_backend.switching_to();
        let language = self.user_language();
        recommended_first(snapshot.backends(), recommended)
            .into_iter()
            .map(|backend| {
                let family = myna_core::language::ModelFamily::from_id(backend.provider());
                let best = family
                    .filter(|_| is_recommended(&backend, pill_for))
                    .map(|family| recommendation_label(family, language.as_deref()).text);
                // A model snapd lists before its install is done cannot be
                // chosen: snapd would refuse the connect (#51).
                let installing = self.installing(&backend).map(|install| {
                    ui::installing_text(match install {
                        ModelInstall::Running(percent) => percent,
                        ModelInstall::Confirming => None,
                    })
                });
                crate::processing_ui::ModelChoice {
                    snap: backend.provider().to_owned(),
                    name: model_family(backend.provider()).name,
                    connected: snapshot.connected().contains(&backend),
                    in_use: chosen.as_ref() == Some(&backend),
                    switching: switching_to.as_ref() == Some(&backend),
                    installing,
                    best,
                }
            })
            .collect()
    }

    fn set_features(&self, features: Option<myna_graphs::features::Features>) {
        let features = super::LiveFeatures::Followed(features);
        if *self.features.borrow() == features {
            return;
        }
        *self.features.borrow_mut() = features;
        self.sync_backend_streams();
        if let Some(ui) = self.this.upgrade() {
            ui.rebuild_diagnostics_page();
            // A native backend's page shows what the daemon just said of it.
            if ui.runtime.kind() == RuntimeKind::Native {
                ui.rediscover();
            }
        }
    }

    fn use_store(&self, store: &gio::Settings) {
        *self.store.borrow_mut() = Some(store.clone());
        myna_settings::graphs::on_change_event(store, {
            let ui = std::rc::Weak::clone(&self.this);
            move |_| {
                if let Some(ui) = ui.upgrade() {
                    ui.sync_backend_streams();
                }
            }
        });
        self.sync_backend_streams();
    }

    fn show_model(&self, snap: Option<&str>, shared: Option<String>) {
        if let Some(ui) = self.this.upgrade() {
            ui.open_model(snap, shared);
        }
    }

    fn switch_to(&self, snap: &str) {
        let Some(ui) = self.this.upgrade() else {
            return;
        };
        let snapshot = self.active_backend.snapshot();
        let backend = snapshot
            .backends()
            .iter()
            .find(|backend| backend.provider() == snap)
            .cloned();
        if let Some(backend) = backend {
            ui.begin_backend_switch(backend, Role::Myna);
        }
    }

    fn cancel_switch(&self) {
        self.active_backend.cancel_pending();
    }

    fn connect(&self, snap: &str) {
        let Some(ui) = self.this.upgrade() else {
            return;
        };
        let snapshot = self.active_backend.snapshot();
        let backend = snapshot
            .backends()
            .iter()
            .find(|backend| backend.provider() == snap)
            .cloned();
        if let Some(backend) = backend {
            ui.begin_backend_switch(backend, Role::Beside);
        }
    }

    fn speech_models(&self, ask: AskRemove) -> Option<ui::SpeechModels> {
        Some(self.this.upgrade()?.speech_models(ask))
    }

    fn hint(&self) -> Option<String> {
        let running =
            self.model_installs
                .borrow()
                .iter()
                .find_map(|(family, install)| match install {
                    ModelInstall::Running(percent) => Some((*family, *percent)),
                    ModelInstall::Confirming => None,
                });
        let better = self.recommendation().and_then(|found| found.better);
        match (running, better) {
            (Some((family, percent)), _) => Some(installing_hint(family, percent).text),
            (None, Some(family)) => {
                Some(better_model_hint(family, self.user_language().as_deref()).text)
            }
            (None, None) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::*;
    use super::super::*;
    use super::*;
    use crate::processing_ui::ModelHub;
    use myna_control::backend_apply::ApplyPreview;
    #[test]
    fn a_switch_report_says_what_ran_and_what_is_connected_now() {
        let parakeet = BackendIdentity::new("myna-parakeet", "provider");
        let snapshot = ConnectionSnapshot::new(
            vec![parakeet.clone()],
            ActiveBackendState::Connected(parakeet),
        );
        let ran = || {
            vec![myna_control::domain::CommandResult::new(
                "snap",
                vec!["disconnect".to_owned(), "myna:backend".to_owned()],
                Some(1),
                "",
                "cannot disconnect",
            )]
        };
        let unread = myna_control::domain::BackendSurfaceError::new(
            myna_control::domain::BackendSurface::Connections,
            "snap connections failed",
            "",
        );

        let (summary, details) = switch_report(&SwitchOutcome::Failed {
            completed: ran(),
            error: myna_control::ports::SystemConfiguratorError::authorization_denied(
                "snap",
                Vec::new(),
                None,
                "access denied",
            ),
            final_snapshot: None,
            discovery_error: Some(unread.clone()),
        });
        assert_eq!(summary, "The change could not be made.");
        for fact in [
            "Final connections could not be verified: snap connections failed",
            "snap disconnect myna:backend",
            "cannot disconnect",
            "access denied",
        ] {
            assert!(details.contains(fact), "{fact:?} missing from {details}");
        }

        let (summary, details) = switch_report(&SwitchOutcome::Disagreed {
            completed: ran(),
            final_snapshot: snapshot.clone(),
        });
        assert_eq!(
            summary,
            "The change ran, but the connections do not match it."
        );
        assert!(details.contains("Final connections: connected"));
        assert!(details.contains("myna-parakeet"));
        assert!(details.contains("snap disconnect myna:backend"));

        let (summary, details) = switch_report(&SwitchOutcome::StaleDiscovery {
            final_snapshot: snapshot,
        });
        assert_eq!(
            summary,
            "The connections changed before the change could start. Try again."
        );
        assert!(details.contains("Final connections: connected"));
        assert!(!details.contains("snapd operations"));

        let (summary, details) = switch_report(&SwitchOutcome::FinalDiscoveryFailed {
            completed: Vec::new(),
            error: unread,
        });
        assert_eq!(
            summary,
            "The change ran, but the connections could not be read back."
        );
        assert!(details.contains("No snapd operations completed."));
        assert!(details.ends_with("snap connections failed"));
    }

    #[test]
    fn a_switch_that_did_not_take_is_logged_in_snapds_words() {
        let parakeet = BackendIdentity::new("myna-parakeet", "provider");
        let snapshot = ConnectionSnapshot::new(
            vec![parakeet.clone()],
            ActiveBackendState::Connected(parakeet),
        );
        let refused = |message: &str| {
            myna_control::ports::SystemConfiguratorError::request_execution(
                "POST /v2/interfaces",
                Some(409),
                message,
            )
        };
        let unread = myna_control::domain::BackendSurfaceError::new(
            myna_control::domain::BackendSurface::Connections,
            "snapd went away",
            "",
        );
        for (outcome, logged) in [
            (
                SwitchOutcome::Busy {
                    change: "Install \"myna-whisper\" snap".to_owned(),
                    final_snapshot: snapshot.clone(),
                },
                Some("still busy with \"Install \"myna-whisper\" snap\""),
            ),
            (
                SwitchOutcome::Failed {
                    completed: Vec::new(),
                    error: refused("installing"),
                    final_snapshot: None,
                    discovery_error: None,
                },
                Some("privileged configuration failed: installing"),
            ),
            (
                SwitchOutcome::Disagreed {
                    completed: Vec::new(),
                    final_snapshot: snapshot.clone(),
                },
                Some("the connections do not match it"),
            ),
            (
                SwitchOutcome::StaleDiscovery {
                    final_snapshot: snapshot.clone(),
                },
                Some("the connections changed first"),
            ),
            (
                SwitchOutcome::FinalDiscoveryFailed {
                    completed: Vec::new(),
                    error: unread,
                },
                Some("snapd went away"),
            ),
            (
                SwitchOutcome::Applied {
                    completed: Vec::new(),
                    final_snapshot: snapshot.clone(),
                },
                None,
            ),
            (
                SwitchOutcome::Noop {
                    final_snapshot: snapshot.clone(),
                },
                None,
            ),
            (
                SwitchOutcome::Cancelled {
                    completed: Vec::new(),
                    final_snapshot: Some(snapshot.clone()),
                    discovery_error: None,
                },
                None,
            ),
        ] {
            assert_eq!(
                switch_failure_log(&outcome).as_deref(),
                logged,
                "{outcome:?}"
            );
        }
    }

    /// Issue #51: what held a switch, and a model that could not be put
    /// back, are each said.
    #[test]
    fn a_switch_report_names_what_held_it() {
        let parakeet = BackendIdentity::new("myna-parakeet", "provider");
        let connected = ConnectionSnapshot::new(
            vec![parakeet.clone()],
            ActiveBackendState::Connected(parakeet.clone()),
        );
        let (summary, details) = switch_report(&SwitchOutcome::Busy {
            change: "Install \"myna-whisper\" snap from \"edge\" channel".to_owned(),
            final_snapshot: connected,
        });
        assert_eq!(
            summary,
            "The system is still installing or updating this model or Myna. Try again once it is done."
        );
        assert!(
            details.contains("Final connections: connected"),
            "{details}"
        );
        assert!(
            details.ends_with(
                "snapd is still working on:\nInstall \"myna-whisper\" snap from \"edge\" channel"
            ),
            "{details}"
        );
    }

    /// snapd as side-by-side models see it: a switch's connect adds its
    /// model beside the connected ones, and discoveries mark Myna's model
    /// as the settings hold it.
    struct SideBySide {
        connected: RefCell<Vec<&'static str>>,
        store: gio::Settings,
        plans: RefCell<Vec<String>>,
        /// A connect that waits on a password prompt nobody answers.
        stalled: std::cell::Cell<bool>,
        kind: std::cell::Cell<RuntimeKind>,
        refreshes: std::cell::Cell<usize>,
    }

    impl SideBySide {
        fn snapshot(&self) -> ConnectionSnapshot {
            let backend = |snap: &str| BackendIdentity::new(snap, "provider");
            let connected: Vec<_> = self.connected.borrow().iter().map(|s| backend(s)).collect();
            let active = match connected.as_slice() {
                [] => ActiveBackendState::Disconnected,
                [one] => ActiveBackendState::Connected(one.clone()),
                many => ActiveBackendState::MultiplyConnected(many.to_vec()),
            };
            let models = ["myna-nemotron", "myna-parakeet", "myna-whisper"];
            ConnectionSnapshot::new(models.map(backend).to_vec(), active)
                .prefer(myna_settings::graphs::speech_model_in(&self.store).as_deref())
        }
    }

    #[async_trait::async_trait(?Send)]
    impl BackendRepository for SideBySide {
        async fn discover(
            &self,
            _cancellation: CancellationToken,
        ) -> Result<ConnectionSnapshot, myna_control::domain::BackendSurfaceError> {
            Ok(self.snapshot())
        }

        async fn read_snapshot(
            &self,
            backend: &BackendIdentity,
            _cancellation: CancellationToken,
        ) -> myna_control::domain::BackendSnapshot {
            myna_control::domain::BackendSnapshot::empty(backend.clone())
        }

        async fn refresh(
            &self,
            _cancellation: CancellationToken,
        ) -> Result<ConnectionSnapshot, myna_control::domain::BackendSurfaceError> {
            self.refreshes.set(self.refreshes.get() + 1);
            Ok(self.snapshot())
        }
    }

    #[async_trait::async_trait(?Send)]
    impl PackageRuntime for SideBySide {
        fn kind(&self) -> RuntimeKind {
            self.kind.get()
        }

        fn capabilities(&self) -> myna_control::runtime::RuntimeCapabilities {
            myna_control::runtime::RuntimeCapabilities::ALL
        }

        async fn set_up(
            &self,
            _plan: &myna_control::runtime::SetUpPlan,
            _cancellation: CancellationToken,
        ) -> Result<(), myna_control::ports::SystemConfiguratorError> {
            unreachable!("connecting a model never sets up")
        }

        async fn install_provider(
            &self,
            _snap: &str,
            _cancellation: CancellationToken,
        ) -> Result<Option<String>, myna_control::ports::SystemConfiguratorError> {
            unreachable!("connecting a model never installs one")
        }

        async fn activity(
            &self,
            _change_id: &str,
            _cancellation: CancellationToken,
        ) -> Result<myna_control::activity::Activity, String> {
            unreachable!("connecting a model follows no install")
        }

        async fn switch_connection(
            &self,
            plan: &myna_control::active_backend::SwitchPlan,
            cancellation: CancellationToken,
        ) -> Result<
            Vec<myna_control::domain::CommandResult>,
            myna_control::ports::SystemConfiguratorFailure,
        > {
            while self.stalled.get() && !cancellation.is_cancelled() {
                glib::timeout_future(std::time::Duration::from_millis(10)).await;
            }
            if cancellation.is_cancelled() {
                return Err(myna_control::ports::SystemConfiguratorFailure::new(
                    Vec::new(),
                    myna_control::ports::SystemConfiguratorError::Cancelled,
                ));
            }
            for operation in
                myna_control::adapters::snap::system_configurator::switch_requests(plan)
            {
                self.plans
                    .borrow_mut()
                    .push(operation.arguments().join(" "));
            }
            let snap = plan.selected().provider();
            let snap = ["myna-nemotron", "myna-parakeet", "myna-whisper"]
                .into_iter()
                .find(|known| *known == snap)
                .expect("a known model");
            self.connected.borrow_mut().push(snap);
            Ok(Vec::new())
        }

        async fn restart_daemon(
            &self,
            _cancellation: CancellationToken,
        ) -> Result<(), myna_control::ports::SystemConfiguratorError> {
            Ok(())
        }

        async fn configure_backend(
            &self,
            _preview: &ApplyPreview,
            _cancellation: CancellationToken,
        ) -> Result<
            Vec<myna_control::domain::CommandResult>,
            myna_control::ports::SystemConfiguratorFailure,
        > {
            unreachable!("connecting a model applies no settings")
        }
    }

    fn side_by_side() -> (Rc<BackendUi>, Rc<SideBySide>) {
        let store = crate::processing_ui::tests::store(&myna_graphs::graphs::Graphs::shipped());
        side_by_side_over(store.clone(), store)
    }

    /// `snapd_store` is what discoveries read; `ui_store` is the handle
    /// the window starts with.
    fn side_by_side_over(
        snapd_store: gio::Settings,
        ui_store: gio::Settings,
    ) -> (Rc<BackendUi>, Rc<SideBySide>) {
        side_by_side_with(snapd_store, ui_store, None)
    }

    fn side_by_side_with(
        snapd_store: gio::Settings,
        ui_store: gio::Settings,
        general: Option<Rc<myna_control::myna_settings::MynaSettingsController>>,
    ) -> (Rc<BackendUi>, Rc<SideBySide>) {
        let machine = Rc::new(SideBySide {
            connected: RefCell::new(vec!["myna-parakeet"]),
            store: snapd_store,
            plans: RefCell::default(),
            stalled: std::cell::Cell::default(),
            kind: std::cell::Cell::new(RuntimeKind::Snap),
            refreshes: std::cell::Cell::default(),
        });
        let repo = Rc::clone(&machine);
        let runtime = Rc::clone(&machine);
        let controller = BackendController::new(repo);
        let TestUi { ui, .. } = test_ui_ports_settings(controller, Vec::new(), runtime, general);
        *ui.store.borrow_mut() = Some(ui_store);
        ui.controller.observe({
            let ui = Rc::downgrade(&ui);
            move |event| {
                if let Some(ui) = ui.upgrade() {
                    ui.on_controller_event(event);
                }
            }
        });
        ui.trigger_discovery();
        settle(|| ui.active_backend.chosen().is_some());
        (ui, machine)
    }

    fn myna_s(ui: &BackendUi) -> Option<String> {
        ui.active_backend
            .chosen()
            .map(|backend| backend.provider().to_owned())
    }

    /// A file on Whisper, captions on Nemotron and dictation on Parakeet run
    /// at once: each pick connects its model beside the others and leaves
    /// Myna's model, stored before the second connect so setups naming none
    /// never lose theirs.
    #[test]
    fn models_picked_for_setups_connect_beside_myna_s_model() {
        on_gtk_thread(|| {
            let (ui, machine) = side_by_side();
            assert_eq!(myna_s(&ui).as_deref(), Some("myna-parakeet"));
            assert_eq!(ui.myna_model(), None, "one model needs no stored choice");

            ModelHub::connect(ui.as_ref(), "myna-whisper");
            settle(|| {
                machine.connected.borrow().len() == 2 && ui.active_backend.switching_to().is_none()
            });
            assert_eq!(
                ui.myna_model().as_deref(),
                Some("myna-parakeet"),
                "pinned first"
            );
            ModelHub::connect(ui.as_ref(), "myna-nemotron");
            settle(|| {
                machine.connected.borrow().len() == 3 && ui.active_backend.switching_to().is_none()
            });

            assert_eq!(
                *machine.plans.borrow(),
                [
                    "connect myna:backend myna-whisper:provider",
                    "--user restart snap.myna.myna.service",
                    "connect myna:backend myna-nemotron:provider",
                    "--user restart snap.myna.myna.service",
                ],
                "nothing disconnected"
            );
            assert_eq!(myna_s(&ui).as_deref(), Some("myna-parakeet"));
            let choices = ModelHub::choices(ui.as_ref());
            assert!(choices.iter().all(|c| c.connected), "{choices:?}");
            assert_eq!(
                choices
                    .iter()
                    .filter(|c| c.in_use)
                    .map(|c| c.snap.as_str())
                    .collect::<Vec<_>>(),
                ["myna-parakeet"]
            );
        });
    }

    /// "When to transcribe" is about the model the dictation key runs on: a
    /// setup's own before Myna's, and what its engine says over what its
    /// family does.
    #[test]
    fn when_to_transcribe_follows_the_model_dictation_runs_on() {
        on_gtk_thread(|| {
            use myna_graphs::features::{Features, SpeechFeatures};

            let general = myna_control::myna_settings::MynaSettingsController::load(Rc::new(
                myna_control::adapters::client_settings::GioClientSettings::open_with_backend(
                    &crate::processing_ui::tests::schema_source(),
                    &gio::functions::memory_settings_backend_new(),
                )
                .unwrap(),
            ));
            let shown = || {
                let value = general
                    .shown_value(myna_settings::settings::KEY_STREAMING_MODE)
                    .unwrap();
                value.as_str().unwrap().to_owned()
            };
            let mut setups = myna_graphs::graphs::Graphs::shipped();
            let store = crate::processing_ui::tests::store(&setups);
            let (ui, _machine) =
                side_by_side_with(store.clone(), store.clone(), Some(Rc::clone(&general)));
            ModelHub::use_store(ui.as_ref(), &store);
            assert_eq!(shown(), "streaming", "Parakeet, Myna's model");

            let active = setups.active.clone().unwrap();
            setups.graph_mut(&active).unwrap().model.provider = Some("myna-whisper".into());
            myna_settings::graphs::write(&setups, &store).unwrap();
            settle(|| shown() == "batch");
            assert_eq!(shown(), "batch", "the setup's own model, Whisper");

            let says = |streaming| {
                let whisper = SpeechFeatures {
                    provider: "myna-whisper".into(),
                    answered: true,
                    streaming,
                    ..SpeechFeatures::default()
                };
                ui.set_features(Some(Features {
                    speech: vec![whisper],
                    diarization: false,
                    default_speech: None,
                }));
            };
            says(Some(true));
            assert_eq!(shown(), "streaming", "an engine that streams");
            says(Some(false));
            assert_eq!(shown(), "batch", "one that cannot, as on an NPU");
            says(None);
            assert_eq!(shown(), "batch", "an older model: its family's default");
        });
    }

    /// The daemon asks a native backend after the page is built, so what it
    /// answers has to be read again; a snap's page comes from snapd.
    #[test]
    fn a_native_page_is_read_again_when_the_daemon_says_more() {
        on_gtk_thread(|| {
            use crate::processing_ui::ModelHub;
            use myna_graphs::features::{Features, SpeechFeatures};

            for (kind, reads) in [(RuntimeKind::Native, 1), (RuntimeKind::Snap, 0)] {
                let (ui, machine) = side_by_side();
                settle(|| !ui.controller.discovery_loading());
                machine.kind.set(kind);
                let before = machine.refreshes.get();
                for _ in 0..2 {
                    ui.set_features(Some(Features {
                        speech: vec![SpeechFeatures {
                            provider: "myna-parakeet".into(),
                            answered: true,
                            device: Some("npu".into()),
                            ..SpeechFeatures::default()
                        }],
                        default_speech: None,
                        diarization: false,
                    }));
                    settle(|| !ui.controller.discovery_loading());
                }
                assert_eq!(machine.refreshes.get() - before, reads, "{kind:?}");
            }
        });
    }

    /// A password prompt nobody answers holds the switch for minutes (#68):
    /// Cancel ends it, leaves the old model and makes every row live again.
    #[test]
    fn a_switch_waiting_on_a_prompt_can_be_cancelled() {
        on_gtk_thread(|| {
            let (ui, machine) = side_by_side();
            machine.stalled.set(true);
            ModelHub::switch_to(ui.as_ref(), "myna-whisper");
            settle(|| ui.active_backend.switching_to().is_some());
            assert!(
                ModelHub::choices(ui.as_ref())
                    .iter()
                    .any(|choice| choice.switching)
            );

            ModelHub::cancel_switch(ui.as_ref());
            settle(|| ui.active_backend.switching_to().is_none());

            assert!(ModelHub::choices(ui.as_ref()).iter().all(|c| !c.switching));
            assert_eq!(*machine.connected.borrow(), ["myna-parakeet"]);
            assert_eq!(myna_s(&ui).as_deref(), Some("myna-parakeet"));
        });
    }

    /// Making a connected model Myna's is a setting: no connect, no restart.
    #[test]
    fn a_connected_model_becomes_myna_s_without_a_connect() {
        on_gtk_thread(|| {
            let (ui, machine) = side_by_side();
            machine.connected.borrow_mut().push("myna-whisper");
            ui.trigger_discovery();
            settle(|| {
                ModelHub::choices(ui.as_ref())
                    .iter()
                    .all(|c| c.snap == "myna-nemotron" || c.connected)
            });

            ModelHub::switch_to(ui.as_ref(), "myna-whisper");
            // The store is written by the settings writer's own thread, so
            // it can trail the model Settings has already shown.
            settle(|| {
                ui.active_backend.switching_to().is_none()
                    && ui.myna_model().is_some()
                    && myna_s(&ui).is_some()
            });

            assert!(
                machine.plans.borrow().is_empty(),
                "{:?}",
                machine.plans.borrow()
            );
            assert_eq!(ui.myna_model().as_deref(), Some("myna-whisper"));
            assert_eq!(myna_s(&ui).as_deref(), Some("myna-whisper"));
        });
    }

    /// Several connected and none stored: Model Settings says to choose.
    #[test]
    fn several_models_and_none_chosen_ask_for_a_choice() {
        on_gtk_thread(|| {
            fn walk(widget: &gtk::Widget, out: &mut Vec<String>) {
                if let Some(page) = widget.downcast_ref::<adw::StatusPage>() {
                    out.push(page.title().to_string());
                }
                if let Some(label) = widget.downcast_ref::<gtk::Label>() {
                    out.push(label.label().to_string());
                }
                let mut child = widget.first_child();
                while let Some(c) = child {
                    walk(&c, out);
                    child = c.next_sibling();
                }
            }
            let (ui, machine) = side_by_side();
            machine.connected.borrow_mut().push("myna-whisper");
            ui.trigger_discovery();
            settle(|| ui.active_backend.chosen().is_none());
            ui.sync_backend_tab();
            let mut labels = Vec::new();
            walk(ui.backend_slot.upcast_ref(), &mut labels);
            assert!(
                labels.iter().any(|l| l == "No model chosen for dictation"),
                "{labels:?}"
            );
        });
    }

    /// The first pick of an unconnected model on a file setup, with no
    /// model stored for Myna, stores the setup's model and Myna's, whatever
    /// handles the pages were opened with: each keyfile handle writes the
    /// whole file from what it has read.
    #[test]
    fn the_first_pick_on_a_file_setup_is_stored_with_myna_s_model() {
        on_gtk_thread(|| {
            let dir = std::env::temp_dir().join(format!("myna-first-pick-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let file = dir.join("keyfile");
            drop(std::fs::remove_file(&file));
            let handle = || {
                crate::processing_ui::tests::store_over(
                    &gio::functions::keyfile_settings_backend_new(
                        file.to_str().unwrap(),
                        "/",
                        None,
                    ),
                )
            };
            let mut graphs = myna_graphs::graphs::Graphs::shipped();
            let mut setup = myna_graphs::graphs::Graph::new("files", "Files", vec![]);
            setup.kind = myna_graphs::graphs::Kind::File;
            setup.source = myna_graphs::graphs::Source::File;
            graphs.graphs.push(setup);
            let pages = handle();
            myna_settings::graphs::write(&graphs, &pages).unwrap();
            let (ui, machine) = side_by_side_over(pages.clone(), handle());
            let processing = crate::processing_ui::ProcessingUi::install(
                &adw::NavigationView::new(),
                &adw::PreferencesPage::new(),
                &adw::ToastOverlay::new(),
                pages,
            );
            let hub = Rc::downgrade(&ui);
            processing.set_model_hub(hub);

            crate::graphs_ui::pick_model(&processing, "files", "myna-whisper", false);
            settle(|| {
                machine.connected.borrow().len() == 2 && ui.active_backend.switching_to().is_none()
            });

            let stored = handle();
            assert_eq!(
                myna_settings::graphs::read(&stored)
                    .graph("files")
                    .and_then(|g| g.model.provider.clone())
                    .as_deref(),
                Some("myna-whisper"),
                "the setup keeps its model"
            );
            assert_eq!(
                myna_settings::graphs::speech_model_in(&stored).as_deref(),
                Some("myna-parakeet")
            );
        });
    }
}
