//! GTK/libadwaita wiring for the onboarding wizard.
//!
//! Thin, like [`crate::backend_ui`]: [`crate::onboarding`] decides what is
//! missing, how to install it, and when the flow may advance; this module
//! renders that, connects and restarts what the user installed, and closes
//! when the user is done.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gtk::glib;
use gtk4 as gtk;
use libadwaita as adw;
use libadwaita::prelude::*;

use crate::active_backend::{ensure_backend_active, Settled, SetupError, SetupStage, SnapdWait};
use crate::adapters::snap_backend::SnapBackendRepository;
use crate::adapters::snapd_client::UnixSocketSnapdClient;
use crate::adapters::system_configurator::PkexecSystemConfigurator;
use crate::command::{CancellationToken, GioCommandRunner};
use crate::domain::BackendSurfaceError;
use crate::install_failure;
use crate::install_progress::{Phase, Progress, Tracker, STALL};
use crate::onboarding::{
    assess, can_advance, completes, failed_set_up_step, flag_enabled, forward_leads,
    input_method_blocker, install_view, installs, model_offer, needs_onboarding, next_install,
    polls, remaining_download, seed_spoken_language, set_up_plan, set_up_steps, settled,
    spoken_language, while_installing, Component, ComponentId, ComponentState, DownloadSize,
    InstallView, Machine, ModelOffer, Step, Unavailable, Waiting,
};
use crate::ports::{
    BackendRepository, ClientSettings, SystemConfigurator, SystemConfiguratorError,
};
use crate::shortcut_ui::set_class;
use crate::snap_changes::{failed_install, pending_install, ApplyProgress};
use crate::snap_install::{follow_change_observed, ChangeFailure, Follow};
use crate::ui;
use myna_platform::components::{Components, Purpose};

/// How often the component step re-reads the machine while something is
/// missing: snapd's snaps and connections each time.
const POLL_INTERVAL: Duration = Duration::from_secs(2);
/// How long setting up waits for snapd to finish installing Myna or a model,
/// which may still be downloading it.
const SNAPD_TIMEOUT: Duration = Duration::from_secs(15 * 60);
/// How long "All required components installed" shows before the wizard moves on by
/// itself.
const BEAT: Duration = Duration::from_secs(1);
/// How long setting up runs before its spinner shows. Restarting the daemon
/// alone takes a fraction of this, and a spinner flashing past reads as a
/// glitch.
const SPINNER_DELAY: Duration = Duration::from_secs(1);
/// How long setting up waits for the restarted daemon to claim its bus
/// name, about 0.4 s on Noble, before moving on regardless.
const DAEMON_START_TIMEOUT: Duration = Duration::from_secs(10);
/// How often an install's change is read for its progress.
const FOLLOW_INTERVAL: Duration = Duration::from_secs(1);

/// Where a row's install stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Install {
    /// snapd is installing it: its polkit prompt may still be open, and the
    /// position grows as its downloads arrive.
    Running(Progress),
    /// snapd is done; the row waits for a read that shows it.
    Confirming,
}

/// Where the wizard was opened from, which decides what Done does.
#[derive(Clone, Copy)]
pub enum Opener<'a> {
    /// First run: Done opens the settings window.
    FirstRun,
    /// The settings window's menu: modal over it, and Done closes only the
    /// wizard.
    Settings(&'a gtk::Window),
}

pub struct OnboardingUi {
    window: ui::OnboardingWindow,
    /// Done closes only the wizard, leaving the settings window it opened
    /// from; on first run there is none, and Done opens it.
    keeps_settings: bool,
    components_page: ui::OnboardingComponents,
    shortcut_page: ui::OnboardingShortcut,
    shortcut: Rc<crate::shortcut_ui::ShortcutControl>,
    repository: Rc<dyn BackendRepository>,
    configurator: Rc<dyn SystemConfigurator>,
    /// The desktop's pieces: the shell extension, the input method.
    desktop: Rc<dyn Components>,
    step: Cell<Step>,
    components: RefCell<Vec<Component>>,
    nvidia_gpu: bool,
    /// The user's languages, most preferred first, once read: the model
    /// offered is the one recommended for them.
    languages: RefCell<Option<Vec<String>>>,
    /// Where the spoken language is set once Whisper is installed; absent
    /// when the store cannot be opened.
    settings: Option<Rc<dyn ClientSettings>>,
    /// Why the last assessment could not read the machine.
    problem: RefCell<Option<String>>,
    busy: Cell<bool>,
    /// The button's run is installing what is missing, one step at a time.
    running: Cell<bool>,
    /// The run's current step.
    run_step: Cell<Option<ComponentId>>,
    /// Bumped by every install step, so a read that started before one is
    /// not taken for the machine after it.
    epoch: Cell<u64>,
    installs: RefCell<BTreeMap<ComponentId, Install>>,
    /// Stop following installs when the wizard closes; snapd carries on.
    install_cancellation: CancellationToken,
    follow_interval: Cell<Duration>,
    /// How long a download may go without a byte before the page says it
    /// waits for the store.
    stall: Cell<Duration>,
    stage: RefCell<Option<SetupStage>>,
    setup_cancellation: RefCell<Option<CancellationToken>>,
    /// Setting up has run past [`SPINNER_DELAY`], so the footer says so.
    setup_slow: Cell<bool>,
    /// The last setup did not leave dictation running.
    setup_failed: Cell<bool>,
    /// The last install ended without its component: what failed and what to
    /// do, kept under the button until the next try or until nothing is
    /// missing.
    install_failure: RefCell<Option<String>>,
    /// snapd's changes since the wizard opened have been read for a failed
    /// install.
    history_read: Cell<bool>,
    /// The user asked to stop the install under way: the page says so until
    /// it ends, and its end is not a failure.
    cancelling: Cell<bool>,
    /// The snapd changes Cancel has asked to abort, this run.
    stopped: RefCell<std::collections::BTreeSet<String>>,
    spinner_timer: RefCell<Option<glib::SourceId>>,
    /// The last line logged, so a poll repeats none.
    logged: RefCell<String>,
    assessing: Cell<bool>,
    poll_interval: Cell<Duration>,
    poll: RefCell<Option<glib::SourceId>>,
    beat_length: Cell<Duration>,
    beat: RefCell<Option<glib::SourceId>>,
    daemon_start_timeout: Cell<Duration>,
}

impl OnboardingUi {
    /// Build and present the wizard against the real snapd and snap ports.
    pub fn present(application: &adw::Application, initial: Vec<Component>) -> Rc<Self> {
        let runner = Arc::new(GioCommandRunner);
        Self::present_with_ports(
            application,
            initial,
            Rc::new(SnapBackendRepository::new(
                runner.clone(),
                Arc::new(UnixSocketSnapdClient::new()),
            )),
            Rc::new(PkexecSystemConfigurator::new(runner)),
            crate::platform::Platform::current().components(),
            open_settings(),
            || myna_core::locale::preferred_languages(&myna_core::locale::SystemLocale::default()),
            Opener::FirstRun,
        )
    }

    /// Opened from the settings window, the wizard is modal over it: its
    /// own operations cannot start while the wizard sets a backend up.
    /// `languages` runs off the main thread, since the system reader may
    /// block on the system bus; nothing installs until it answers.
    #[expect(
        clippy::too_many_arguments,
        reason = "dependency-injection entry point wiring onboarding ports and callbacks"
    )]
    pub fn present_with_ports(
        application: &adw::Application,
        initial: Vec<Component>,
        repository: Rc<dyn BackendRepository>,
        configurator: Rc<dyn SystemConfigurator>,
        desktop: Rc<dyn Components>,
        settings: Option<Rc<dyn ClientSettings>>,
        languages: impl FnOnce() -> Vec<String> + Send + 'static,
        opener: Opener,
    ) -> Rc<Self> {
        let window = ui::OnboardingWindow::new(application);
        if let Opener::Settings(parent) = opener {
            window.set_transient_for(Some(parent));
            window.set_modal(true);
        }
        let welcome = ui::OnboardingWelcome::new();
        let components_page = ui::OnboardingComponents::new();
        let shortcut_page = ui::OnboardingShortcut::new();

        let navigation = window.navigation();
        for (step, content) in [
            (Step::Welcome, welcome.upcast_ref::<gtk::Widget>()),
            (Step::Components, components_page.upcast_ref()),
            (Step::Shortcut, shortcut_page.upcast_ref()),
        ] {
            let toolbar = adw::ToolbarView::new();
            // Each page already heads itself with its title.
            toolbar.add_top_bar(&adw::HeaderBar::builder().show_title(false).build());
            toolbar.set_content(Some(content));
            navigation.add(&adw::NavigationPage::with_tag(
                &toolbar,
                &step_title(step),
                step_name(step),
            ));
        }

        let shortcut = crate::shortcut_ui::ShortcutControl::attach(
            shortcut_page.shortcut_box(),
            shortcut_page.shortcut_button(),
            window.overlay(),
            crate::shortcut_ui::Surface::Onboarding,
            shortcut_page.in_place(),
            Box::new({
                let description = shortcut_page.description();
                move |state, _| {
                    description.set_label(&crate::shortcut_ui::onboarding_description(state));
                    ui::narrow::set_verbatim(
                        &description,
                        *state == crate::shortcut::ShortcutState::Unsupported,
                    );
                }
            }),
        );
        let ui = Rc::new(Self {
            window: window.clone(),
            keeps_settings: matches!(opener, Opener::Settings(_)),
            components_page: components_page.clone(),
            shortcut_page: shortcut_page.clone(),
            shortcut,
            repository,
            configurator,
            desktop,
            step: Cell::new(Step::first()),
            components: RefCell::new(initial),
            nvidia_gpu: crate::machine::has_nvidia_gpu(),
            languages: RefCell::default(),
            settings,
            problem: RefCell::default(),
            busy: Cell::new(false),
            running: Cell::new(false),
            run_step: Cell::new(None),
            epoch: Cell::new(0),
            installs: RefCell::default(),
            install_cancellation: CancellationToken::new(),
            follow_interval: Cell::new(FOLLOW_INTERVAL),
            stall: Cell::new(STALL),
            stage: RefCell::default(),
            setup_cancellation: RefCell::default(),
            setup_slow: Cell::new(false),
            setup_failed: Cell::new(false),
            install_failure: RefCell::default(),
            history_read: Cell::new(false),
            cancelling: Cell::new(false),
            stopped: RefCell::default(),
            spinner_timer: RefCell::default(),
            logged: RefCell::default(),
            assessing: Cell::new(false),
            poll_interval: Cell::new(POLL_INTERVAL),
            poll: RefCell::new(None),
            beat_length: Cell::new(BEAT),
            beat: RefCell::new(None),
            daemon_start_timeout: Cell::new(DAEMON_START_TIMEOUT),
        });

        shortcut_page.log_out_button().connect_clicked({
            let overlay = window.overlay();
            move |_| log_out(&overlay)
        });
        ui.shortcut.connect_changed(Box::new({
            let ui = Rc::downgrade(&ui);
            move || {
                if let Some(ui) = ui.upgrade() {
                    if ui.step.get() == Step::Shortcut {
                        ui.render();
                    }
                }
            }
        }));
        components_page.install_button().connect_clicked({
            let ui = Rc::downgrade(&ui);
            move |_| {
                if let Some(ui) = ui.upgrade() {
                    ui.install_all();
                }
            }
        });

        components_page.cancel_button().connect_clicked({
            let ui = Rc::downgrade(&ui);
            move |_| {
                if let Some(ui) = ui.upgrade() {
                    ui.cancel_install();
                }
            }
        });

        window.forward_button().connect_clicked({
            let ui = Rc::downgrade(&ui);
            move |_| {
                if let Some(ui) = ui.upgrade() {
                    ui.advance();
                }
            }
        });
        // The visible page is the step: going back is the navigation view's
        // own, from the header bar, Escape or Alt+Left.
        navigation.connect_visible_page_notify({
            let ui = Rc::downgrade(&ui);
            move |navigation| {
                let step = navigation
                    .visible_page()
                    .and_then(|page| page.tag())
                    .and_then(|tag| step_named(&tag));
                if let (Some(ui), Some(step)) = (ui.upgrade(), step) {
                    ui.step.set(step);
                    ui.render();
                }
            }
        });
        // What changes outside the wizard (the Extensions app, a terminal)
        // shows once the window regains focus.
        window.connect_is_active_notify({
            let ui = Rc::downgrade(&ui);
            move |window| {
                if let Some(ui) = ui.upgrade() {
                    if window.is_active()
                        && ui.step.get() == Step::Components
                        && !ui.busy.get()
                        && !ui.running.get()
                    {
                        ui.refresh_assessment();
                    }
                }
            }
        });
        // The application owns the window, so it outlives this call; without a
        // strong reference living alongside it every button would upgrade a
        // dead weak reference and do nothing. The reference is dropped when
        // the window closes, which breaks the cycle it forms.
        // Closing also stops a setup still waiting on snapd, so nothing is
        // connected or restarted behind a closed wizard.
        window.connect_close_request({
            let held = RefCell::new(Some(ui.clone()));
            move |_| {
                if let Some(ui) = held.borrow_mut().take() {
                    ui.install_cancellation.cancel();
                    if let Some(cancellation) = ui.setup_cancellation.take() {
                        ui.log("setup: cancelled, the wizard closed");
                        cancellation.cancel();
                    }
                }
                glib::Propagation::Proceed
            }
        });

        crate::app::install_appearance_policy(window.upcast_ref());
        ui.read_languages(languages);
        ui.render();
        window.present();
        ui
    }

    /// Re-read the machine and re-render. Costs snapd's snaps and
    /// connections, and runs when the window regains focus on the component
    /// step and while that step polls.
    fn refresh_assessment(self: &Rc<Self>) {
        if self.assessing.replace(true) {
            return;
        }
        let epoch = self.epoch.get();
        let ui = Rc::downgrade(self);
        let repository = self.repository.clone();
        let configurator = self.configurator.clone();
        let desktop = self.desktop.clone();
        glib::spawn_future_local(async move {
            let reading =
                read_machine(repository.as_ref(), configurator.as_ref(), desktop.as_ref()).await;
            let Some(ui) = ui.upgrade() else {
                return;
            };
            ui.assessing.set(false);
            if ui.epoch.get() != epoch {
                ui.refresh_assessment();
                return;
            }
            let before = ui.shown();
            ui.take_reading(reading);
            if !ui.running.get() {
                ui.follow_installs_elsewhere().await;
            }
            // The user installed the last piece while watching: finish for
            // them, as Next would.
            let finish = ui.step.get() == Step::Components
                && !ui.busy.get()
                && !ui.running.get()
                && completes(&before, &ui.shown());
            if finish {
                ui.finish_setup(Step::Shortcut, true);
            } else {
                ui.render();
            }
        });
    }

    /// Take what a read found as the machine, settling the installs it
    /// confirms.
    fn take_reading(&self, (components, problem): Reading) {
        self.installs
            .borrow_mut()
            .retain(|_, install| *install != Install::Confirming);
        match &problem {
            Some(problem) => self.log(&format!("assessment: {problem}")),
            None => self.log(&format!("assessment: {}", describe(&components))),
        }
        self.problem.replace(problem);
        self.components.replace(components);
    }

    /// The model the wizard installs, once the user's languages are known.
    fn offer(&self) -> Option<ModelOffer> {
        self.languages
            .borrow()
            .as_deref()
            .map(|languages| model_offer(languages, self.nvidia_gpu))
    }

    fn read_languages(self: &Rc<Self>, read: impl FnOnce() -> Vec<String> + Send + 'static) {
        let ui = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let languages = gio::spawn_blocking(read).await;
            if let (Some(ui), Ok(languages)) = (ui.upgrade(), languages) {
                ui.languages.replace(Some(languages));
                if let Some(offer) = ui.offer() {
                    ui.log(&format!("offer: {offer:?}"));
                }
                ui.render();
            }
        });
    }

    /// After installing `offer`, tell Whisper the language to decode in,
    /// unless the user chose one.
    fn seed_spoken_language(&self, offer: &ModelOffer) {
        let language = self
            .languages
            .borrow()
            .as_deref()
            .and_then(|languages| spoken_language(offer, languages));
        let (Some(language), Some(settings)) = (language, &self.settings) else {
            return;
        };
        match seed_spoken_language(settings.as_ref(), &language) {
            Ok(true) => self.log(&format!("spoken language: set to {language}")),
            Ok(false) => self.log("spoken language: kept the user's choice"),
            Err(error) => self.log(&format!("spoken language: not set: {error}")),
        }
    }

    /// The components as the step shows them: one snapd is still
    /// installing is missing until its change is done.
    fn shown(&self) -> Vec<Component> {
        let installing: Vec<ComponentId> = self.installs.borrow().keys().copied().collect();
        while_installing(&self.components.borrow(), &installing)
    }

    /// What is installing, the button's run or a change started elsewhere,
    /// with its download's percentage once known.
    fn in_progress(&self) -> Option<(ComponentId, Progress)> {
        let installs = self.installs.borrow();
        let id = self
            .run_step
            .get()
            .or_else(|| installs.keys().next().copied())?;
        let progress = match installs.get(&id) {
            Some(Install::Running(progress)) => *progress,
            _ => Progress::default(),
        };
        Some((id, progress))
    }

    /// Install every missing component the wizard can, in order: the flag,
    /// the app, the model and the extension. One polkit prompt is the only
    /// question: the flag, the snaps and the model's connect go through one
    /// privileged set-up. A dismissed prompt stops the run silently, a
    /// failure with a toast whose Details open the report; either way the
    /// button offers again what is still missing. Once nothing is left it
    /// sets dictation up and moves on, as Next would.
    fn install_all(self: &Rc<Self>) {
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
    async fn follow_installs_elsewhere(self: &Rc<Self>) {
        let Some(offer) = self.offer() else {
            return;
        };
        let missing: Vec<(ComponentId, &'static str, u64)> = self
            .shown()
            .iter()
            .filter(|component| component.state == ComponentState::Missing)
            .filter(|component| !self.installs.borrow().contains_key(&component.id))
            .filter_map(|component| {
                installs(component.id, &offer).map(|(snap, bytes)| (component.id, snap, bytes))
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
        let configurator = self.configurator.clone();
        let cancellation = self.install_cancellation.clone();
        let interval = self.follow_interval.get();
        let stall = self.stall.get();
        let snap = snap.to_owned();
        glib::spawn_future_local(async move {
            let sleep = |interval| -> std::pin::Pin<Box<dyn std::future::Future<Output = ()>>> {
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
    fn cancel_install(self: &Rc<Self>) {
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
            .filter_map(|(id, _)| installs(*id, &offer).map(|(snap, _)| snap))
            .collect();
        self.log("install: stopping it as asked");
        self.render();
        let ui = Rc::downgrade(self);
        let configurator = self.configurator.clone();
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
            let outcome = match &change {
                Some(change) => {
                    if let Some(ui) = ui.upgrade() {
                        ui.stopped.borrow_mut().insert(change.clone());
                    }
                    configurator
                        .abort_change(change, CancellationToken::new())
                        .await
                }
                None => Err(SystemConfiguratorError::Cancelled),
            };
            let Some(ui) = ui.upgrade() else {
                return;
            };
            match outcome {
                Ok(()) => ui.log("install: snapd is undoing it"),
                // Between two of the helper's changes: it starts the next
                // one by itself, which the run stops as it appears.
                Err(SystemConfiguratorError::Cancelled) if change.is_none() && ui.running.get() => {
                    ui.log("install: no change to stop yet, the next one is");
                }
                // No change to stop, or the prompt dismissed: it goes on.
                Err(SystemConfiguratorError::Cancelled)
                | Err(SystemConfiguratorError::AuthorizationDenied { .. }) => {
                    ui.cancelling.set(false);
                    ui.log("install: not stopped");
                }
                Err(error) => {
                    ui.cancelling.set(false);
                    ui.toast_report(
                        gettextrs::gettext("Could not cancel the install"),
                        crate::backend_ui::system_failure_summary(&error),
                        crate::backend_ui::system_error_details(&error),
                    );
                }
            }
            ui.render();
        });
    }

    fn announce_failure(&self, heading: String, error: &SystemConfiguratorError) {
        self.install_failure.replace(Some(install_failure::note(
            &heading,
            &install_failure::cause_of(error),
        )));
        self.toast_report(
            heading,
            crate::backend_ui::system_failure_summary(error),
            crate::backend_ui::system_error_details(error),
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
    fn toast_report(&self, heading: String, summary: String, details: String) {
        let toast = adw::Toast::builder()
            .title(crate::markup::escape_markup(&heading))
            .button_label(gettextrs::gettext("Details"))
            .build();
        toast.connect_button_clicked({
            let window = self.window.clone();
            move |_| {
                ui::OperationErrorDialog::new(&heading, &summary, &details).present(Some(&window));
            }
        });
        self.window.overlay().add_toast(toast);
    }

    fn advance(self: &Rc<Self>) {
        // The gate lives here, not on the button: a step can also be advanced
        // by activating the button from the keyboard or a screen reader, and
        // an insensitive widget still emits `clicked` when told to.
        let step = self.step.get();
        let held = self.busy.get() || self.running.get();
        if (step == Step::Components && held) || !can_advance(step, &self.shown()) {
            return;
        }
        // Set up already; only the pause before moving on is left.
        if let Some(beat) = self.beat.take() {
            beat.remove();
            self.move_on(Step::Shortcut);
            return;
        }
        match self.step.get().next() {
            Some(step) if self.step.get() == Step::Components => self.finish_setup(step, false),
            Some(step) => self.window.navigation().push_by_tag(step_name(step)),
            None => self.finish(),
        }
    }

    /// Connect the backend and restart the daemon against it, so the next
    /// step finds dictation running. A store install usually auto-connects
    /// the backend; when it did not, snapd asks polkit once. With `pause`, the
    /// step first shows that everything is installed for a beat.
    fn finish_setup(self: &Rc<Self>, next: Step, pause: bool) {
        if self.busy.replace(true) {
            return;
        }
        let cancellation = CancellationToken::new();
        self.setup_cancellation.replace(Some(cancellation.clone()));
        self.setup_slow.set(false);
        self.setup_failed.set(false);
        self.spinner_timer
            .replace(Some(glib::timeout_add_local_once(SPINNER_DELAY, {
                let ui = Rc::downgrade(self);
                move || {
                    if let Some(ui) = ui.upgrade() {
                        ui.spinner_timer.take();
                        ui.setup_slow.set(true);
                        ui.render();
                    }
                }
            })));
        self.render();
        let ui = Rc::downgrade(self);
        let repository = self.repository.clone();
        let configurator = self.configurator.clone();
        let preferred = self.offer().map(|offer| offer.snap());
        let interval = self.poll_interval.get();
        let previous_owner = self.shortcut.owner();
        glib::spawn_future_local(async move {
            let sleep = |interval| -> std::pin::Pin<Box<dyn std::future::Future<Output = ()>>> {
                Box::pin(glib::timeout_future(interval))
            };
            let wait = SnapdWait {
                interval,
                timeout: SNAPD_TIMEOUT,
                sleep: &sleep,
                cancellation,
            };
            let report = {
                let ui = ui.clone();
                move |stage: SetupStage| {
                    if let Some(ui) = ui.upgrade() {
                        ui.log(&format!("setup: {}", stage_log(&stage)));
                        ui.stage.replace(Some(stage));
                        ui.render();
                    }
                }
            };
            let outcome = ensure_backend_active(
                repository.as_ref(),
                configurator.as_ref(),
                preferred,
                &wait,
                &report,
            )
            .await;
            if outcome == Ok(Settled::Restarted) {
                wait_for_daemon(&ui, previous_owner).await;
            }
            let Some(ui) = ui.upgrade() else {
                return;
            };
            match &outcome {
                Ok(_) => ui.log("setup: done"),
                Err(SetupError::Cancelled) => ui.log("setup: cancelled"),
                Err(error) => ui.log(&format!("setup: failed: {error}")),
            }
            ui.setup_cancellation.take();
            if let Some(timer) = ui.spinner_timer.take() {
                timer.remove();
            }
            ui.setup_slow.set(false);
            ui.stage.take();
            ui.busy.set(false);
            ui.setup_failed.set(outcome.is_err());
            ui.render();
            // Back during the first second leaves the setup to finish there.
            let here = ui.step.get() == Step::Components;
            match outcome {
                Ok(_) if !here => {}
                Ok(_) if pause => ui.pause_before(next),
                Ok(_) => ui.move_on(next),
                // Dismissing the prompt was the user's answer; Next asks again.
                Err(SetupError::Cancelled) => {}
                Err(SetupError::Failed(message)) => ui.announce_setup_failure(message),
                Err(SetupError::Busy(change)) => ui.toast_report(
                    gettextrs::gettext("Could not set up Dictation"),
                    gettextrs::gettext(
                        "The system is busy installing software. Try again in a moment.",
                    ),
                    change,
                ),
                Err(SetupError::Step(error)) => {
                    ui.announce_failure(gettextrs::gettext("Could not set up Dictation"), &error)
                }
            }
        });
    }

    /// Move on to `next` once the status has been readable for a beat.
    fn pause_before(self: &Rc<Self>, next: Step) {
        let ui = Rc::downgrade(self);
        let beat = glib::timeout_add_local_once(self.beat_length.get(), move || {
            let Some(ui) = ui.upgrade() else {
                return;
            };
            ui.beat.take();
            ui.move_on(next);
        });
        self.beat.replace(Some(beat));
    }

    /// Show the shortcut step, setting the default key as it arrives.
    fn move_on(&self, next: Step) {
        self.window.navigation().push_by_tag(step_name(next));
        self.shortcut.install_default();
    }

    /// The probe polls and pauses shorter than a person needs.
    pub fn set_poll_interval(&self, interval: Duration) {
        self.poll_interval.set(interval);
        self.follow_interval.set(interval);
        self.stall.set(interval * 10);
    }

    pub fn set_beat(&self, beat: Duration) {
        self.beat_length.set(beat);
    }

    /// A probe whose stand-in daemon never restarts need not wait for it.
    pub fn set_daemon_start_timeout(&self, timeout: Duration) {
        self.daemon_start_timeout.set(timeout);
    }

    /// The widgets the headless probe drives the wizard through. It holds
    /// these and drops the controller, the way the application does.
    pub fn window(&self) -> ui::OnboardingWindow {
        self.window.clone()
    }

    /// The component step's page, for the probe to read what it shows.
    pub fn components_page(&self) -> ui::OnboardingComponents {
        self.components_page.clone()
    }

    pub fn shortcut_button(&self) -> gtk::Button {
        self.shortcut_page.shortcut_button()
    }

    pub fn shortcut(&self) -> Rc<crate::shortcut_ui::ShortcutControl> {
        self.shortcut.clone()
    }

    /// Done closes the wizard. On first run it opens the settings window
    /// first, so the application never has none, and that window keeps asking
    /// for a log out while one is still needed. Opened from the settings
    /// window, the wizard closes alone and the window stays.
    fn finish(&self) {
        if !self.keeps_settings {
            if let Some(application) = self.window.application().and_downcast::<adw::Application>()
            {
                // The wizard is gone before the window opens: a window
                // mapped beside another is placed clear of it, which on
                // Xfce left Settings low on the screen under the dock.
                let waiting = Waiting::of(&self.components.borrow());
                let held = application.hold();
                self.window.close();
                glib::idle_add_local_once(move || {
                    crate::app::build_settings_window(&application, waiting);
                    drop(held);
                });
                return;
            }
        }
        self.window.close();
    }

    fn render(self: &Rc<Self>) {
        let step = self.step.get();
        let components = self.shown();

        self.window.set_title(Some(&step_title(step)));
        // Setting up restarts the daemon; leaving mid-way would strand it.
        // Before the spinner shows the arrow stays: hiding it for a
        // fraction of a second flashed it.
        let setting_up = step == Step::Components && self.busy.get() && self.setup_slow.get();
        // A model downloading is stopped with Cancel, not left behind a Back
        // that shows nothing of it.
        let installing = self.running.get()
            || self
                .installs
                .borrow()
                .values()
                .any(|install| matches!(install, Install::Running(_)));
        if let Some(page) = self.window.navigation().visible_page() {
            page.set_can_pop(!setting_up && !(step == Step::Components && installing));
        }

        // An insensitive button drops the window's focus, and a screen reader
        // then says nothing, so a finished run hands it to Next.
        let install = self.components_page.install_button();
        let install_focused =
            GtkWindowExt::focus(&self.window).as_ref() == Some(install.upcast_ref());
        self.render_components(&components, setting_up);
        let waiting = Waiting::of(&components);
        self.shortcut_page
            .relogin_box()
            .set_visible(waiting.is_some());
        if let Some(waiting) = waiting {
            self.shortcut_page
                .relogin_note()
                .set_property("label", waiting.sentence());
        }
        let forward = self.window.forward_button();
        if step.next().is_some() {
            forward.set_label(&gettextrs::gettext("Next"));
            forward.update_property(&[gtk::accessible::Property::Description(
                &gettextrs::gettext("Continue to the next onboarding step."),
            )]);
        } else {
            forward.set_label(&gettextrs::gettext("Done"));
            forward.update_property(&[gtk::accessible::Property::Description(
                &gettextrs::gettext("Close Myna Settings."),
            )]);
        }
        let held = match step {
            Step::Components => self.busy.get() || self.running.get(),
            // Done under a capture in place would drop the key half chosen.
            Step::Shortcut => self.shortcut.capturing(),
            Step::Welcome => false,
        };
        set_class(
            &forward,
            "suggested-action",
            !held && forward_leads(step, &components, self.shortcut.needs_key()),
        );
        forward.set_sensitive(!held && can_advance(step, &components));
        if install_focused && !install.is_sensitive() && forward.is_sensitive() {
            forward.grab_focus();
        }
        self.watch(!self.busy.get() && !self.running.get() && polls(step, &components));
        // Going back during the pause stays back.
        if step != Step::Components {
            if let Some(beat) = self.beat.take() {
                beat.remove();
            }
        }
    }

    /// The one button, as the last assessment and what is installing make
    /// it, and the line under it: what installing downloads, what is under
    /// way, or how setting up went.
    fn render_components(&self, components: &[Component], setting_up: bool) {
        let page = &self.components_page;
        let progress = self.in_progress();
        let view = install_view(components, progress.map(|(id, _)| id));
        let offer = view == InstallView::Offer;
        page.show_install_label(match view {
            InstallView::Offer => "offer",
            InstallView::Installing(_) => "installing",
            InstallView::Installed => "installed",
            // Nothing to click: the line below says what to do.
            InstallView::Blocked => "offer",
        });
        let button = page.install_button();
        button.set_visible(view != InstallView::Blocked);
        let held = install_button_held(self.running.get(), self.busy.get());
        // Held, the button stays sensitive so it keeps the window's focus, but
        // takes no input and is dimmed as an insensitive one is; `install_all`
        // already refuses a second run.
        let model = self.offer();
        button.set_sensitive((offer && model.is_some() && !self.busy.get()) || held);
        button.set_can_target(!held);
        set_class(&button, "dim-label", held);
        // Next leads once nothing required is missing; insensitive, the
        // accent would only read as a faded call to act.
        set_class(
            &button,
            "suggested-action",
            offer && needs_onboarding(components),
        );
        let stage = self.stage.borrow();
        let install_failure = self
            .install_failure
            .borrow()
            .clone()
            .filter(|_| needs_onboarding(components));
        let failed = self.setup_failed.get() && !self.busy.get() && !needs_onboarding(components);
        let busy = match (&*stage, progress) {
            (Some(stage), _) if setting_up => Some((stage_text(stage), stage_text(stage), None)),
            (_, Some((id, progress))) => {
                let bytes = model
                    .and_then(|offer| installs(id, &offer))
                    .map_or(0, |(_, bytes)| bytes);
                let text = if self.cancelling.get() {
                    gettextrs::gettext("Cancelling the install…")
                } else {
                    step_text(id, progress, bytes)
                };
                Some((
                    component_step_name(id),
                    text,
                    Some(f64::from(progress.percent) / 100.0),
                ))
            }
            _ => None,
        };
        // Only an install snapd runs can be stopped: not the prompt before
        // it, nor the steps after it.
        let stoppable = !setting_up
            && progress.is_some_and(|(id, _)| {
                matches!(self.installs.borrow().get(&id), Some(Install::Running(_)))
            });
        page.show_cancel(stoppable, !self.cancelling.get());
        let input_method = input_method_blocker(components).filter(|_| !self.busy.get());
        let size = match model.filter(|_| offer) {
            Some(model) => match remaining_download(components, &model) {
                DownloadSize::Exact(0) => String::new(),
                DownloadSize::Exact(bytes) => download_size(bytes),
                DownloadSize::UpTo(bytes) => {
                    // TRANSLATORS: {size} is a download size, such as "4.2 GB".
                    let frame = gettextrs::gettext("Up to {size}");
                    frame.replace("{size}", &download_size(bytes))
                }
            },
            None => String::new(),
        };
        // The button has the window's focus while the run goes, and a screen
        // reader speaks a change to the focused control but not to a label
        // beside it. So its description is the step, without the percentage,
        // which would be read at every tick; with nothing running it is the
        // download size.
        page.describe_install(install_description(
            busy.as_ref().map(|(step, _, _)| step.as_str()),
            &size,
        ));
        let note = if input_method == Some(Unavailable::Incompatible) {
            gettextrs::gettext(
                "Another input method is in use, and Dictation types through IBus. Choose IBus in the system settings.",
            )
        } else if input_method.is_some() {
            gettextrs::gettext(
                "The input method IBus is not installed. Install the “ibus” package, then log out and back in.",
            )
        } else if let Some(failure) = install_failure.clone() {
            failure
        } else if failed {
            gettextrs::gettext("Dictation is not set up yet. Select Next to try again.")
        } else if needs_onboarding(components) && self.problem.borrow().is_some() {
            gettextrs::gettext("Setup status unavailable. The log has the details.")
        } else {
            size
        };
        page.show_status(match &busy {
            Some((_, text, Some(fraction))) => ui::ComponentsStatus::Installing(text, *fraction),
            Some((_, text, None)) => ui::ComponentsStatus::Busy(text),
            None if failed || input_method.is_some() || install_failure.is_some() => {
                ui::ComponentsStatus::Warning(&note)
            }
            None if note.is_empty() => ui::ComponentsStatus::Hidden,
            None => ui::ComponentsStatus::Note(&note),
        });
    }

    /// Start or stop the component step's poll.
    fn watch(self: &Rc<Self>, wanted: bool) {
        let mut poll = self.poll.borrow_mut();
        if !wanted {
            if let Some(source) = poll.take() {
                source.remove();
            }
            return;
        }
        if poll.is_none() {
            let ui = Rc::downgrade(self);
            *poll = Some(glib::timeout_add_local(
                self.poll_interval.get(),
                move || {
                    if let Some(ui) = ui.upgrade() {
                        ui.refresh_assessment();
                    }
                    glib::ControlFlow::Continue
                },
            ));
        }
    }

    /// Say what the wizard found or did, once per change, to the journal
    /// when launched from the desktop and to stderr from a terminal.
    fn log(&self, line: &str) {
        if *self.logged.borrow() != line {
            glib::g_message!(crate::LOG_DOMAIN, "onboarding {}", line);
            self.logged.replace(line.to_owned());
        }
    }

    /// A toast rather than a dialog: setting up may have started by itself,
    /// and the step stays usable, Next retrying.
    fn announce_setup_failure(&self, message: String) {
        let heading = gettextrs::gettext("Could not set up Dictation");
        self.toast_report(heading.clone(), heading, message);
    }
}

impl Drop for OnboardingUi {
    fn drop(&mut self) {
        for source in [
            self.poll.take(),
            self.beat.take(),
            self.spinner_timer.take(),
        ]
        .into_iter()
        .flatten()
        {
            source.remove();
        }
    }
}

/// Wait for the restarted daemon, a new owner of its name, so the shortcut
/// step arrives showing the key rather than "not running". A daemon that does
/// not start in time is left for that step to show.
async fn wait_for_daemon(ui: &std::rc::Weak<OnboardingUi>, previous: Option<String>) {
    let mut waited = Duration::ZERO;
    loop {
        let Some(strong) = ui.upgrade() else {
            return;
        };
        // Closing the wizard takes the cancellation.
        if strong.setup_cancellation.borrow().is_none() {
            return;
        }
        if let Some(owner) = strong.shortcut.owner() {
            if Some(&owner) != previous.as_ref() {
                return;
            }
        }
        if waited >= strong.daemon_start_timeout.get() {
            strong.log("setup: the daemon did not claim its name in time");
            return;
        }
        drop(strong);
        let interval = Duration::from_millis(100);
        glib::timeout_future(interval).await;
        waited += interval;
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

/// What a step of the button's run is called, as the line under the button
/// says it beside the spinner, and as a screen reader hears it.
fn component_step_name(id: ComponentId) -> String {
    match id {
        ComponentId::UserDaemons => gettextrs::gettext("Enabling user daemons support"),
        ComponentId::Myna => gettextrs::gettext("Installing Dictation app"),
        ComponentId::Model => gettextrs::gettext("Installing speech-to-text model"),
        ComponentId::InputMethod => gettextrs::gettext("Setting up the input method"),
        ComponentId::StatusSurface => gettextrs::gettext("Setting up the dictation indicator"),
    }
}

/// A step of the run as the line under the button says it: by name, its
/// download size while it fetches, its percentage once bytes arrive, and
/// that it waits for the store when none has for a while. `bytes` is what
/// the step is expected to download.
fn step_text(id: ComponentId, progress: Progress, bytes: u64) -> String {
    let percent = |step: String| {
        // TRANSLATORS: {step} is what is installing, such as "Installing speech-to-text model", and {percent} how much of its download has arrived.
        let frame = gettextrs::gettext("{step} ({percent}%)");
        frame
            .replace("{step}", &step)
            .replace("{percent}", &progress.percent.to_string())
    };
    match (id, progress.phase) {
        (ComponentId::Model, Phase::Downloading { .. }) if bytes > 0 => {
            // TRANSLATORS: {size} is a download size, such as "740 MB".
            let step = gettextrs::gettext("Downloading speech-to-text model, {size}")
                .replace("{size}", &download_size(bytes));
            percent(step)
        }
        (ComponentId::Model, Phase::Waiting { .. }) => {
            gettextrs::gettext("Waiting for the store to send the speech-to-text model")
        }
        (ComponentId::Myna, Phase::Waiting { .. }) => {
            gettextrs::gettext("Waiting for the store to send the Dictation app")
        }
        (ComponentId::Model | ComponentId::Myna, Phase::Stuck { .. }) => gettextrs::gettext(
            "Still waiting for the store. Check your internet connection: the install resumes when it answers.",
        ),
        (_, Phase::Silent) => {
            // TRANSLATORS: {step} is what is installing, such as "Installing speech-to-text model".
            gettextrs::gettext("{step}: the snap service is not answering")
                .replace("{step}", &component_step_name(id))
        }
        (_, Phase::Downloading { .. }) => percent(component_step_name(id)),
        _ => component_step_name(id),
    }
}

/// The toast's heading when a step of the run fails.
fn install_failed(id: ComponentId) -> String {
    match id {
        ComponentId::UserDaemons => gettextrs::gettext("Could not let Myna run in the background"),
        ComponentId::Myna => gettextrs::gettext("Installing the Dictation app failed"),
        ComponentId::Model => gettextrs::gettext("Installing the speech-to-text model failed"),
        ComponentId::InputMethod => gettextrs::gettext("Setting up the input method failed"),
        ComponentId::StatusSurface => {
            gettextrs::gettext("Setting up the dictation indicator failed")
        }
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
    let desktop = strong.desktop.clone();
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

/// Ask the desktop's session manager to log out, which confirms with the
/// user. Without one, or when it refuses, a toast says so.
pub(crate) fn log_out(overlay: &adw::ToastOverlay) {
    let overlay = overlay.clone();
    glib::spawn_future_local(async move {
        let Some(logout) = crate::platform::Platform::current().logout() else {
            overlay.add_toast(adw::Toast::new(&gettextrs::gettext(
                "Log out from your desktop's menu.",
            )));
            return;
        };
        if let Err(error) = logout.log_out().await {
            glib::g_warning!(crate::LOG_DOMAIN, "log out: {error}");
            overlay.add_toast(adw::Toast::new(&gettextrs::gettext(
                "Could not ask the desktop to log out.",
            )));
        }
    });
}

/// What a desktop component of the wizard is for.
fn purpose_of(id: ComponentId) -> Option<Purpose> {
    match id {
        ComponentId::InputMethod => Some(Purpose::TextInput),
        ComponentId::StatusSurface => Some(Purpose::StatusSurface),
        ComponentId::UserDaemons | ComponentId::Myna | ComponentId::Model => None,
    }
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
        .filter_map(|id| installs(*id, &offer).map(|(snap, bytes)| (*id, snap, bytes)))
        .collect();
    let plan = set_up_plan(steps, &offer);
    let installs_model = plan.connect.is_some();
    strong.log(&format!("set-up: {plan:?} under one prompt"));
    let configurator = strong.configurator.clone();
    let cancellation = strong.install_cancellation.clone();
    let interval = strong.follow_interval.get();
    let stall = strong.stall.get();
    drop(strong);

    let finished = Rc::new(RefCell::new(None));
    glib::spawn_future_local({
        let configurator = configurator.clone();
        let finished = finished.clone();
        async move {
            let outcome = configurator.set_up(&plan, CancellationToken::new()).await;
            finished.replace(Some(outcome));
        }
    });
    let mut trackers: BTreeMap<ComponentId, Tracker> = BTreeMap::new();
    let wizard = ui.clone();
    let outcome = loop {
        if let Some(outcome) = finished.take() {
            break outcome;
        }
        if cancellation.is_cancelled() {
            return Err(cancelled);
        }
        let read = configurator.changes_in_progress(cancellation.clone()).await;
        let Some(ui) = ui.upgrade() else {
            return Err(cancelled);
        };
        if read.is_err() {
            // Nothing is known of the download: age the last reading, so a
            // silent snapd does not leave "downloading" on the page.
            for (id, _, _) in &snaps {
                if let Some(tracker) = trackers.get_mut(id) {
                    let progress = tracker.unreadable(Instant::now());
                    ui.installs
                        .borrow_mut()
                        .insert(*id, Install::Running(progress));
                    ui.render();
                }
            }
        }
        let mut to_stop = Vec::new();
        if let Ok(changes) = read {
            for (id, snap, expected) in &snaps {
                let Some(change) = pending_install(&changes, snap) else {
                    continue;
                };
                // Cancel stands until the run ends: the helper starts its
                // next command by itself, and its change is stopped as it
                // appears.
                if ui.cancelling.get() && ui.stopped.borrow_mut().insert(change.id().to_owned()) {
                    to_stop.push(change.id().to_owned());
                }
                let progress = trackers
                    .entry(*id)
                    .or_insert_with(|| Tracker::new(*expected, stall))
                    .observe(change, Instant::now());
                ui.run_step.set(Some(*id));
                ui.installs
                    .borrow_mut()
                    .insert(*id, Install::Running(progress));
                ui.render();
            }
        }
        drop(ui);
        for change in to_stop {
            let stopping = configurator
                .abort_change(&change, CancellationToken::new())
                .await;
            if let Some(ui) = wizard.upgrade() {
                match stopping {
                    Ok(()) => ui.log(&format!("install: stopped change {change} as it started")),
                    Err(error) => {
                        ui.cancelling.set(false);
                        ui.log(&format!("install: change {change} not stopped: {error}"));
                    }
                }
            }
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
        strong.repository.clone(),
        strong.configurator.clone(),
        strong.desktop.clone(),
    );
    drop(strong);
    let reading = read_machine(repository.as_ref(), configurator.as_ref(), desktop.as_ref()).await;
    if let Some(ui) = ui.upgrade() {
        ui.take_reading(reading);
    }
}

/// One assessment of what dictation is missing on this machine: one `snap
/// list`, one discovery, snapd's flags over its socket and one call to
/// gnome-shell. A surface that cannot be read counts as nothing found, which
/// opens the wizard: the flow then shows what it could not verify rather than
/// a settings window with no backends and no explanation.
pub async fn assess_machine(
    repository: &dyn BackendRepository,
    configurator: &dyn SystemConfigurator,
    desktop: &dyn Components,
) -> Vec<Component> {
    let (components, problem) = read_machine(repository, configurator, desktop).await;
    let found = problem.unwrap_or_else(|| describe(&components));
    glib::g_message!(crate::LOG_DOMAIN, "onboarding assessment: {found}");
    components
}

/// The dictation settings store, as Myna Settings opens it.
pub(crate) fn open_settings() -> Option<Rc<dyn ClientSettings>> {
    crate::adapters::client_settings::GioClientSettings::open()
        .ok()
        .map(|settings| Rc::new(settings) as Rc<dyn ClientSettings>)
}

/// What one read finds: the components and what it could not read.
type Reading = (Vec<Component>, Option<String>);

/// [`assess_machine`] and what it could not read.
async fn read_machine(
    repository: &dyn BackendRepository,
    configurator: &dyn SystemConfigurator,
    desktop: &dyn Components,
) -> Reading {
    let cancellation = CancellationToken::new();
    let mut problems = Vec::new();
    let user_daemons = configurator
        .user_daemons_enabled(cancellation.clone())
        .await
        .unwrap_or_else(|error| {
            problems.push(error);
            false
        });
    let installed = repository
        .installed_snaps(cancellation.clone())
        .await
        .unwrap_or_else(|error| {
            problems.push(reason(&error));
            Vec::new()
        });
    let backends = repository
        .discover(cancellation)
        .await
        .map(|snapshot| snapshot.backends().len())
        .unwrap_or_else(|error| {
            problems.push(reason(&error));
            0
        });
    problems.dedup();
    // snapd's own words, for the log; the step shows a plain sentence.
    let problem = (!problems.is_empty()).then(|| problems.join("; "));
    let mut machine = Machine {
        user_daemons,
        ..Machine::new(&installed, backends)
    };
    for component in desktop.required() {
        let status = desktop.status(&component.id).await;
        match component.purpose {
            Purpose::StatusSurface => machine.status_surface = status,
            Purpose::TextInput => machine.input_method = Some(status),
        }
    }
    (assess(machine), problem)
}

/// What snap said, which names the cause, over how it exited.
fn reason(error: &BackendSurfaceError) -> String {
    match error.stderr().trim() {
        "" => error.message().to_owned(),
        stderr => stderr.to_owned(),
    }
}

fn describe(components: &[Component]) -> String {
    components
        .iter()
        .map(|component| {
            let state = match component.state {
                ComponentState::Satisfied => "found".to_owned(),
                ComponentState::AfterRelogin => "found, after a re-login".to_owned(),
                ComponentState::Missing => "missing".to_owned(),
                ComponentState::Unavailable(why) => format!("unavailable ({why:?})"),
            };
            format!("{:?} {state}", component.id)
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// A download's size as the rows show it: in whole megabytes from 100 MB to
/// 1 GB, where a decimal only adds noise.
pub(crate) fn download_size(bytes: u64) -> String {
    if !(100_000_000..999_500_000).contains(&bytes) {
        return glib::format_size(bytes).to_string();
    }
    // TRANSLATORS: a download size in megabytes, such as "776 MB"; the space is a no-break space.
    gettextrs::gettext("{megabytes} MB")
        .replace("{megabytes}", &((bytes + 500_000) / 1_000_000).to_string())
}

/// A stage as the line under the button says it, beside the spinner, in the
/// install steps' words and, like them, without an ellipsis.
fn stage_text(stage: &SetupStage) -> String {
    match stage {
        SetupStage::Checking => gettextrs::gettext("Checking the installation"),
        SetupStage::Waiting(progress @ ApplyProgress::Download { .. }) => {
            crate::backend_ui::apply_progress_text(progress)
        }
        SetupStage::Waiting(ApplyProgress::Change { .. }) => {
            gettextrs::gettext("Waiting for other software changes to finish")
        }
        SetupStage::Connecting(_) => gettextrs::gettext("Setting up speech-to-text model"),
        SetupStage::Restarting => gettextrs::gettext("Starting dictation"),
    }
}

/// A stage as the log says it: a download once, not at every byte count.
fn stage_log(stage: &SetupStage) -> String {
    match stage {
        SetupStage::Checking => "checking the connections and snapd".to_owned(),
        SetupStage::Waiting(ApplyProgress::Download { name, total, .. }) => {
            format!(
                "waiting for snapd to download {name} ({})",
                glib::format_size(*total)
            )
        }
        SetupStage::Waiting(ApplyProgress::Change { summary }) => {
            format!("waiting for snapd: {summary}")
        }
        SetupStage::Connecting(snap) => format!("connecting myna:backend to {snap}"),
        SetupStage::Restarting => "restarting snap.myna.myna.service".to_owned(),
    }
}

fn step_name(step: Step) -> &'static str {
    match step {
        Step::Welcome => "welcome",
        Step::Components => "components",
        Step::Shortcut => "shortcut",
    }
}

fn step_named(name: &str) -> Option<Step> {
    [Step::Welcome, Step::Components, Step::Shortcut]
        .into_iter()
        .find(|step| step_name(*step) == name)
}

fn step_title(step: Step) -> String {
    match step {
        Step::Welcome => gettextrs::gettext("Dictation"),
        Step::Components => gettextrs::gettext("Install components"),
        Step::Shortcut => gettextrs::gettext("How to dictate"),
    }
}

/// Whether the install button stays focusable but takes no input: a run, or
/// the set-up after it, is going. Insensitive, it would drop the window's
/// focus, and a screen reader says nothing of an application with none.
fn install_button_held(running: bool, busy: bool) -> bool {
    running || busy
}

/// What the install button adds to its name: the step while one runs, without
/// its percentage, otherwise the download size.
fn install_description<'a>(step: Option<&'a str>, size: &'a str) -> &'a str {
    step.unwrap_or(size)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_install_button_is_held_while_a_run_or_the_set_up_goes() {
        assert!(install_button_held(true, false));
        assert!(install_button_held(false, true));
        assert!(install_button_held(true, true));
    }

    #[test]
    fn the_install_button_is_free_when_nothing_runs() {
        assert!(!install_button_held(false, false));
    }

    #[test]
    fn a_running_step_is_the_buttons_description_not_the_size() {
        assert_eq!(
            install_description(Some("Installing Dictation app"), "776\u{a0}MB"),
            "Installing Dictation app"
        );
    }

    #[test]
    fn the_size_is_the_buttons_description_when_nothing_runs() {
        assert_eq!(install_description(None, "776\u{a0}MB"), "776\u{a0}MB");
    }

    #[test]
    fn the_button_has_no_description_when_nothing_runs_and_there_is_no_size() {
        assert_eq!(install_description(None, ""), "");
    }

    #[test]
    fn a_wait_on_snapd_keeps_its_english_summary_for_the_log() {
        let stage = SetupStage::Waiting(ApplyProgress::Change {
            summary: "Auto-refresh snap \"myna\"".to_owned(),
        });

        assert_eq!(
            stage_text(&stage),
            "Waiting for other software changes to finish"
        );
        assert_eq!(
            stage_log(&stage),
            "waiting for snapd: Auto-refresh snap \"myna\""
        );
    }

    #[test]
    fn a_connect_names_the_model_not_its_engine() {
        let stage = SetupStage::Connecting("myna-parakeet".to_owned());

        assert_eq!(stage_text(&stage), "Setting up speech-to-text model");
        assert_eq!(
            stage_log(&stage),
            "connecting myna:backend to myna-parakeet"
        );
    }

    #[test]
    fn a_download_over_100_mb_is_sized_in_whole_megabytes() {
        assert_eq!(download_size(10_133_504), glib::format_size(10_133_504));
        assert_eq!(download_size(775_593_984), "776\u{a0}MB");
        assert_eq!(download_size(100_000_000), "100\u{a0}MB");
        assert_eq!(download_size(99_999_999), glib::format_size(99_999_999));
        assert_eq!(download_size(999_499_999), "999\u{a0}MB");
        assert_eq!(download_size(999_500_000), glib::format_size(999_500_000));
        assert_eq!(
            download_size(4_172_693_504),
            glib::format_size(4_172_693_504)
        );
    }
}
