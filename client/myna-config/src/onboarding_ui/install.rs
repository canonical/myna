use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::Instant;

use gtk::glib;
use gtk4 as gtk;
use myna_platform::components::Purpose;

use crate::ui;
use myna_control::command::CancellationToken;
use myna_control::downloads::DownloadSize;
use myna_control::install_failure;
use myna_control::install_progress::{Progress, Tracker};
use myna_control::onboarding::{
    ComponentId, ComponentState, ModelOffer, Step, download, failed_set_up_step, flag_enabled,
    installs, next_install, set_up_plan, set_up_steps, settled,
};
use myna_control::ports::{SystemConfigurator, SystemConfiguratorError};
use myna_control::snap_changes::{ChangeInProgress, failed_install, pending_install};
use myna_control::snap_install::{ChangeFailure, Follow, follow_change_observed};

use super::render::install_failed;
use super::{Install, OnboardingUi, read_machine};

impl OnboardingUi {
    /// Install every missing component the wizard can, in order: the flag,
    /// the app, the model and the extension. One polkit prompt is the only
    /// question: the flag, the snaps and the model's connect go through one
    /// privileged set-up. A dismissed prompt stops the run silently, a
    /// failure with a toast whose Details open the report; either way the
    /// button offers again what is still missing. Once nothing is left it
    /// sets dictation up and moves on, as Next would.
    pub(super) fn install_all(self: &Rc<Self>) {
        // The whole run installs one offer, known once the language is read.
        let Some(offer) = self.offer() else {
            return;
        };
        if self.running.get()
            || self.busy.get()
            || !self.installs.borrow().is_empty()
            || next_install(&self.shown(), &[]).is_none()
        {
            return;
        }
        self.running.set(true);
        self.stopped.borrow_mut().clear();
        self.install_failure.take();
        self.log("install: installing every missing component");
        self.render();
        let ui = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let mut done = Vec::new();
            let failure = loop {
                let Some(id) = ui.upgrade().and_then(|ui| next_install(&ui.shown(), &done)) else {
                    break None;
                };
                if let Some(ui) = ui.upgrade() {
                    ui.run_step.set(Some(id));
                    ui.render();
                }
                let set_up = ui
                    .upgrade()
                    .map(|ui| set_up_steps(&ui.shown(), &done))
                    .unwrap_or_default();
                let outcome = if set_up.is_empty() {
                    desktop_step(&ui, id)
                        .await
                        .map(|()| vec![id])
                        .map_err(|error| (id, error))
                } else {
                    set_up_step(&ui, &set_up, offer).await.map(|()| set_up)
                };
                match outcome {
                    Ok(steps) => {
                        done.extend(steps);
                        reread(&ui).await;
                    }
                    Err((id, error)) => break Some((id, error)),
                }
            };
            let Some(ui) = ui.upgrade() else {
                return;
            };
            ui.running.set(false);
            ui.run_step.set(None);
            let cancelled = ui.cancelling.replace(false);
            match failure {
                None => {
                    ui.log("install: done");
                    if ui.step.get() == Step::Components && !ui.busy.get() && settled(&ui.shown()) {
                        ui.finish_setup(Step::Shortcut, true);
                        return;
                    }
                }
                Some((_, SystemConfiguratorError::Cancelled)) => {}
                Some(_) if cancelled => ui.log("install: stopped as asked"),
                Some((id, error)) => ui.announce_failure(install_failed(id), &error),
            }
            ui.render();
        });
    }

    /// Follow an install snapd is already running for a missing row, one
    /// started in a terminal or by a wizard since closed, rather than offer
    /// to start it again. Costs one read of snapd's changes, and only while
    /// such a row is missing.
    pub(super) async fn follow_installs_elsewhere(self: &Rc<Self>) {
        let Some(offer) = self.offer() else {
            return;
        };
        let missing: Vec<(ComponentId, &'static str, u64)> = self
            .shown()
            .iter()
            .filter(|component| component.state == ComponentState::Missing)
            .filter(|component| !self.installs.borrow().contains_key(&component.id))
            .filter_map(|component| {
                let expected = self.expected(component.id, &offer);
                installs(component.id, &offer).map(|snap| (component.id, snap, expected))
            })
            .collect();
        if missing.is_empty() || !flag_enabled(&self.components.borrow()) {
            return;
        }
        let Ok(changes) = self
            .configurator
            .changes_in_progress(CancellationToken::new())
            .await
        else {
            return;
        };
        let mut idle = Vec::new();
        for (id, snap, expected) in missing {
            if self.installs.borrow().contains_key(&id) {
                continue;
            }
            match pending_install(&changes, snap) {
                Some(change) => self.follow_elsewhere(id, snap, change.id().to_owned(), expected),
                None => idle.push((id, snap)),
            }
        }
        self.recall_failed_installs(&idle).await;
    }

    /// A row missing with nothing running for it: when snapd's last install
    /// of its snap failed, say so and what to do, as the wizard that saw it
    /// fail did. Read once per wizard, since the history is the long list.
    async fn recall_failed_installs(&self, idle: &[(ComponentId, &'static str)]) {
        if idle.is_empty()
            || self.install_failure.borrow().is_some()
            || self.history_read.replace(true)
        {
            return;
        }
        let Ok(history) = self
            .configurator
            .finished_changes(CancellationToken::new())
            .await
        else {
            self.history_read.set(false);
            return;
        };
        for (id, snap) in idle {
            let Some(change) = failed_install(&history, snap) else {
                continue;
            };
            self.log(&format!(
                "install: change {} ended {}",
                change.id(),
                change.status()
            ));
            let report = change.err().map_or_else(
                || format!("snapd ended the change as {}", change.status()),
                str::to_owned,
            );
            self.note_failed_follow(*id, &ChangeFailure::Failed(report));
            return;
        }
    }

    /// The bytes installing `id` is measured against: none known, its
    /// downloads are, as snapd announces them.
    pub(super) fn expected(&self, id: ComponentId, offer: &ModelOffer) -> u64 {
        download(id, offer, &self.downloads.borrow()).map_or(0, DownloadSize::bytes)
    }

    fn follow_elsewhere(
        self: &Rc<Self>,
        id: ComponentId,
        snap: &str,
        change_id: String,
        expected: u64,
    ) {
        self.installs
            .borrow_mut()
            .insert(id, Install::Running(Progress::default()));
        self.log(&format!(
            "install: following change {change_id} installing {snap}"
        ));
        let ui = Rc::downgrade(self);
        let configurator = Rc::clone(&self.configurator);
        let cancellation = self.install_cancellation.clone();
        let interval = self.follow_interval.get();
        let stall = self.stall.get();
        let snap = snap.to_owned();
        glib::spawn_future_local(async move {
            let sleep = |interval| -> std::pin::Pin<Box<dyn Future<Output = ()>>> {
                Box::pin(glib::timeout_future(interval))
            };
            let follow = Follow {
                interval,
                sleep: &sleep,
                cancellation,
            };
            let tracker = RefCell::new(Tracker::new(expected, stall));
            let outcome =
                follow_change_observed(configurator.as_ref(), &change_id, &follow, &|change| {
                    let progress = tracker.borrow_mut().observe(change, Instant::now());
                    show_progress(&ui, id, progress);
                })
                .await;
            let Some(ui) = ui.upgrade() else {
                return;
            };
            ui.epoch.set(ui.epoch.get() + 1);
            let cancelled = ui.cancelling.replace(false);
            // Not the user's action here, so a failure only puts Install back.
            match outcome {
                Ok(()) => {
                    ui.log(&format!("install: {snap} installed"));
                    ui.installs.borrow_mut().insert(id, Install::Confirming);
                    ui.refresh_assessment();
                }
                Err(failure) => {
                    ui.log(&format!("install: change {change_id} ended: {failure:?}"));
                    ui.installs.borrow_mut().remove(&id);
                    if !cancelled {
                        ui.note_failed_follow(id, &failure);
                    }
                }
            }
            ui.render();
        });
    }

    /// Stop the install under way: ask snapd to abort its change, which
    /// undoes what it did. snapd asks polkit for the same action as the
    /// install, so a prompt may come; a dismissed one leaves the install
    /// going. The install's end then puts the offer back.
    pub(super) fn cancel_install(self: &Rc<Self>) {
        let Some(offer) = self.offer() else {
            return;
        };
        if self.cancelling.replace(true) {
            return;
        }
        let snaps: Vec<&'static str> = self
            .installs
            .borrow()
            .iter()
            .filter(|(_, install)| matches!(install, Install::Running(_)))
            .filter_map(|(id, _)| installs(*id, &offer))
            .collect();
        self.log("install: stopping it as asked");
        self.render();
        let ui = Rc::downgrade(self);
        let configurator = Rc::clone(&self.configurator);
        glib::spawn_future_local(async move {
            let changes = configurator
                .changes_in_progress(CancellationToken::new())
                .await;
            let change = changes.as_deref().ok().and_then(|changes| {
                snaps
                    .iter()
                    .find_map(|snap| pending_install(changes, snap))
                    .map(|change| change.id().to_owned())
            });
            if let Some(change) = change {
                stop_change(&ui, configurator.as_ref(), &change).await;
                return;
            }
            let Some(ui) = ui.upgrade() else {
                return;
            };
            if ui.running.get() {
                // Between two of the helper's changes: it starts the next
                // one by itself, which the run stops as it appears.
                ui.log("install: no change to stop yet, the next one is");
            } else {
                ui.cancelling.set(false);
                ui.log("install: not stopped");
            }
            ui.render();
        });
    }

    pub(super) fn announce_failure(&self, heading: String, error: &SystemConfiguratorError) {
        self.install_failure.replace(Some(install_failure::note(
            &heading,
            &install_failure::cause_of(error),
        )));
        self.toast_report(
            heading,
            crate::backend_ui::system_failure_summary(error),
            myna_control::failure::system_error_details(error),
        );
    }

    /// A change followed from elsewhere ended without its component.
    fn note_failed_follow(&self, id: ComponentId, failure: &ChangeFailure) {
        let cause = match failure {
            ChangeFailure::Cancelled => return,
            ChangeFailure::Failed(report) => install_failure::classify(report),
            ChangeFailure::Unreadable(_) => install_failure::Cause::Snapd,
        };
        self.install_failure
            .replace(Some(install_failure::note(&install_failed(id), &cause)));
    }

    /// A toast whose Details open the report.
    pub(super) fn toast_report(&self, heading: String, summary: String, details: String) {
        ui::report_toast(&self.window.overlay(), heading, summary, details);
    }
}

/// Hand an install's progress to its row.
fn show_progress(ui: &std::rc::Weak<OnboardingUi>, id: ComponentId, progress: Progress) {
    if let Some(ui) = ui.upgrade() {
        ui.installs
            .borrow_mut()
            .insert(id, Install::Running(progress));
        ui.render();
    }
}

/// The run's last steps: the desktop's own pieces, asked of the user's own
/// session, which needs no authorization.
async fn desktop_step(
    ui: &std::rc::Weak<OnboardingUi>,
    id: ComponentId,
) -> Result<(), SystemConfiguratorError> {
    let Some(strong) = ui.upgrade() else {
        return Err(SystemConfiguratorError::Cancelled);
    };
    let purpose = purpose_of(id);
    let desktop = Rc::clone(&strong.desktop);
    let Some(component) = desktop
        .required()
        .into_iter()
        .find(|component| Some(component.purpose) == purpose)
    else {
        return Ok(());
    };
    strong.epoch.set(strong.epoch.get() + 1);
    strong.log(&format!("desktop: enabling {}", component.id));
    drop(strong);
    let outcome = desktop
        .enable(&component.id)
        .await
        .map_err(crate::platform::step_failure);
    if let Some(ui) = ui.upgrade() {
        ui.epoch.set(ui.epoch.get() + 1);
        match &outcome {
            Ok(()) => ui.log(&format!("desktop: enabled {}", component.id)),
            Err(error) => ui.log(&format!("desktop: {} failed: {error}", component.id)),
        }
    }
    outcome
}

/// What a desktop component of the wizard is for.
fn purpose_of(id: ComponentId) -> Option<Purpose> {
    match id {
        ComponentId::InputMethod => Some(Purpose::TextInput),
        ComponentId::StatusSurface => Some(Purpose::StatusSurface),
        ComponentId::UserDaemons | ComponentId::Myna | ComponentId::Model => None,
    }
}

/// Ask snapd to abort `change`, unless it was asked already or Cancel no
/// longer stands. Refused, the install goes on and Cancel can be pressed
/// again.
async fn stop_change(
    ui: &std::rc::Weak<OnboardingUi>,
    configurator: &dyn SystemConfigurator,
    change: &str,
) {
    let claimed = ui
        .upgrade()
        .is_some_and(|ui| ui.cancelling.get() && ui.stopped.borrow_mut().insert(change.to_owned()));
    if !claimed {
        return;
    }
    let outcome = configurator
        .abort_change(change, CancellationToken::new())
        .await;
    let Some(ui) = ui.upgrade() else {
        return;
    };
    if outcome.is_err() {
        ui.stopped.borrow_mut().remove(change);
        ui.cancelling.set(false);
    }
    match outcome {
        Ok(()) => ui.log(&format!("install: snapd is undoing change {change}")),
        // The prompt dismissed.
        Err(
            SystemConfiguratorError::Cancelled
            | SystemConfiguratorError::AuthorizationDenied { .. },
        ) => ui.log(&format!("install: change {change} not stopped")),
        Err(error) => ui.toast_report(
            gettextrs::gettext("Could not cancel the install"),
            crate::backend_ui::system_failure_summary(&error),
            myna_control::failure::system_error_details(&error),
        ),
    }
    ui.render();
}

/// Show how far each of a set-up's `snaps` is, as snapd's `changes` say, or
/// that they could not be read. Returns the changes Cancel is to stop.
fn show_set_up(
    ui: &Rc<OnboardingUi>,
    snaps: &[(ComponentId, &'static str, u64)],
    trackers: &mut BTreeMap<ComponentId, Tracker>,
    changes: Option<&[ChangeInProgress]>,
    stall: std::time::Duration,
) -> Vec<String> {
    let mut to_stop = Vec::new();
    for (id, snap, expected) in snaps {
        let progress = if let Some(changes) = changes {
            let Some(change) = pending_install(changes, snap) else {
                continue;
            };
            // Cancel stands until the run ends: the helper starts its next
            // command by itself, and its change is stopped as it appears.
            if ui.cancelling.get() {
                to_stop.push(change.id().to_owned());
            }
            ui.run_step.set(Some(*id));
            trackers
                .entry(*id)
                .or_insert_with(|| Tracker::new(*expected, stall))
                .observe(change, Instant::now())
        } else {
            // Nothing is known of the download: age the last reading, so a
            // silent snapd does not leave "downloading" on the page.
            let Some(tracker) = trackers.get_mut(id) else {
                continue;
            };
            tracker.unreadable(Instant::now())
        };
        ui.installs
            .borrow_mut()
            .insert(*id, Install::Running(progress));
        ui.render();
    }
    to_stop
}

/// `steps` as one privileged set-up, one prompt: the flag, the snaps and the
/// model's connect (`onboarding::set_up_plan`). snapd's changes are read
/// meanwhile, so the line under the button names the snap installing and its
/// download. The executor is root and outlives a closed wizard, which only
/// stops following.
async fn set_up_step(
    ui: &std::rc::Weak<OnboardingUi>,
    steps: &[ComponentId],
    offer: ModelOffer,
) -> Result<(), (ComponentId, SystemConfiguratorError)> {
    let cancelled = (ComponentId::UserDaemons, SystemConfiguratorError::Cancelled);
    let Some(strong) = ui.upgrade() else {
        return Err(cancelled);
    };
    strong.epoch.set(strong.epoch.get() + 1);
    let snaps: Vec<(ComponentId, &'static str, u64)> = steps
        .iter()
        .filter_map(|id| {
            installs(*id, &offer).map(|snap| (*id, snap, strong.expected(*id, &offer)))
        })
        .collect();
    let plan = set_up_plan(steps, &offer);
    let installs_model = plan.connect.is_some();
    strong.log(&format!("set-up: {plan:?} under one prompt"));
    let configurator = Rc::clone(&strong.configurator);
    let cancellation = strong.install_cancellation.clone();
    let interval = strong.follow_interval.get();
    let stall = strong.stall.get();
    drop(strong);

    let finished = Rc::new(RefCell::new(None));
    glib::spawn_future_local({
        let configurator = Rc::clone(&configurator);
        let finished = Rc::clone(&finished);
        async move {
            let outcome = configurator.set_up(&plan, CancellationToken::new()).await;
            finished.replace(Some(outcome));
        }
    });
    let mut trackers: BTreeMap<ComponentId, Tracker> = BTreeMap::new();
    let outcome = loop {
        if let Some(outcome) = finished.take() {
            break outcome;
        }
        if cancellation.is_cancelled() {
            return Err(cancelled);
        }
        let read = configurator.changes_in_progress(cancellation.clone()).await;
        let Some(strong) = ui.upgrade() else {
            return Err(cancelled);
        };
        let to_stop = show_set_up(&strong, &snaps, &mut trackers, read.as_deref().ok(), stall);
        drop(strong);
        for change in to_stop {
            stop_change(ui, configurator.as_ref(), &change).await;
        }
        glib::timeout_future(interval).await;
    };

    let Some(ui) = ui.upgrade() else {
        return outcome.map_err(|error| (ComponentId::UserDaemons, error));
    };
    ui.epoch.set(ui.epoch.get() + 1);
    let mut installs = ui.installs.borrow_mut();
    for (id, _, _) in &snaps {
        match outcome {
            Ok(()) => installs.insert(*id, Install::Confirming),
            Err(_) => installs.remove(id),
        };
    }
    drop(installs);
    outcome.map_err(|error| {
        let failed = failed_set_up_step(error.step());
        if matches!(error, SystemConfiguratorError::Cancelled) {
            ui.log("set-up: the prompt was dismissed");
        } else {
            ui.log(&format!("set-up: {failed:?} failed: {error}"));
        }
        (failed, error)
    })?;
    ui.log("set-up: done");
    if installs_model {
        ui.seed_spoken_language(&offer);
    }
    Ok(())
}

/// Re-read the machine between the run's steps.
async fn reread(ui: &std::rc::Weak<OnboardingUi>) {
    let Some(strong) = ui.upgrade() else {
        return;
    };
    let (repository, configurator, desktop) = (
        Rc::clone(&strong.repository),
        Rc::clone(&strong.configurator),
        Rc::clone(&strong.desktop),
    );
    drop(strong);
    let reading = read_machine(repository.as_ref(), configurator.as_ref(), desktop.as_ref()).await;
    if let Some(ui) = ui.upgrade() {
        ui.take_reading(reading);
    }
}
