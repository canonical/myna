//! GTK/libadwaita wiring for the onboarding wizard.
//!
//! Thin, like [`crate::backend_ui`]: [`myna_control::onboarding`] decides what is
//! missing, how to install it, and when the flow may advance; this module
//! renders that, connects and restarts what the user installed, and closes
//! when the user is done.

mod assess;
mod install;
mod render;

pub use self::assess::assess_machine;
pub(crate) use self::assess::log_out;
use self::assess::{Reading, describe, read_machine, wait_for_daemon};
pub(crate) use self::render::size_text;
use self::render::{stage_log, step_name, step_named, step_title};

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::Duration;

use gtk::glib;
use gtk4 as gtk;
use libadwaita as adw;
use libadwaita::prelude::*;

use crate::ui;
use myna_control::active_backend::{
    ActivityWait, Settled, SetupError, SetupStage, ensure_backend_active,
};
use myna_control::command::CancellationToken;
use myna_control::downloads::Downloads;
use myna_control::install_progress::{Progress, STALL};
use myna_control::onboarding::{
    Component, ComponentId, ModelOffer, Step, Waiting, can_advance, completes, model_offer,
    seed_spoken_language, spoken_language, while_installing,
};
use myna_control::ports::{BackendRepository, ClientSettings};
use myna_control::runtime::PackageRuntime;
use myna_platform::components::Components;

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
#[derive(Debug, Clone, Copy)]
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
    runtime: Rc<dyn PackageRuntime>,
    /// The desktop's pieces: the shell extension, the input method.
    desktop: Rc<dyn Components>,
    step: Cell<Step>,
    components: RefCell<Vec<Component>>,
    /// What installing downloads, once the store has said.
    downloads: RefCell<Downloads>,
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
    /// The snapd changes Cancel has asked to abort, this run. Cancel and the
    /// run both look for them: whoever adds one asks snapd, since each ask
    /// may raise a prompt.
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

impl std::fmt::Debug for OnboardingUi {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OnboardingUi").finish_non_exhaustive()
    }
}

impl OnboardingUi {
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
        runtime: Rc<dyn PackageRuntime>,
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
                        *state == myna_control::shortcut::ShortcutState::Unsupported,
                    );
                }
            }),
        );
        let ui = Rc::new(Self {
            window: window.clone(),
            keeps_settings: matches!(opener, Opener::Settings(_)),
            components_page,
            shortcut_page,
            shortcut,
            repository,
            runtime,
            desktop,
            step: Cell::new(Step::first()),
            components: RefCell::new(initial),
            downloads: RefCell::new(Downloads::of_this_machine()),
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

        ui.wire_signals();
        crate::app::install_appearance_policy(window.upcast_ref());
        ui.read_languages(languages);
        ui.read_sizes();
        ui.render();
        window.present();
        ui
    }

    fn wire_signals(self: &Rc<Self>) {
        let window = &self.window;
        let navigation = window.navigation();
        self.shortcut_page.log_out_button().connect_clicked({
            let overlay = window.overlay();
            move |_| log_out(&overlay)
        });
        self.shortcut.connect_changed(Box::new({
            let ui = Rc::downgrade(self);
            move || {
                if let Some(ui) = ui.upgrade()
                    && ui.step.get() == Step::Shortcut
                {
                    ui.render();
                }
            }
        }));
        self.components_page.install_button().connect_clicked({
            let ui = Rc::downgrade(self);
            move |_| {
                if let Some(ui) = ui.upgrade() {
                    ui.install_all();
                }
            }
        });
        self.components_page.cancel_button().connect_clicked({
            let ui = Rc::downgrade(self);
            move |_| {
                if let Some(ui) = ui.upgrade() {
                    ui.cancel_install();
                }
            }
        });
        window.forward_button().connect_clicked({
            let ui = Rc::downgrade(self);
            move |_| {
                if let Some(ui) = ui.upgrade() {
                    ui.advance();
                }
            }
        });
        // The visible page is the step: going back is the navigation view's
        // own, from the header bar, Escape or Alt+Left.
        navigation.connect_visible_page_notify({
            let ui = Rc::downgrade(self);
            move |navigation| {
                let step = navigation
                    .visible_page()
                    .and_then(|page| page.tag())
                    .and_then(|tag| step_named(&tag));
                if let (Some(ui), Some(step)) = (ui.upgrade(), step) {
                    let moved = ui.step.replace(step) != step;
                    ui.render();
                    if moved {
                        focus_page(navigation, &ui.window.forward_button());
                    }
                }
            }
        });
        // What changes outside the wizard (the Extensions app, a terminal)
        // shows once the window regains focus.
        window.connect_is_active_notify({
            let ui = Rc::downgrade(self);
            move |window| {
                if let Some(ui) = ui.upgrade()
                    && window.is_active()
                    && ui.step.get() == Step::Components
                    && !ui.busy.get()
                    && !ui.running.get()
                {
                    ui.refresh_assessment();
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
            let held = RefCell::new(Some(Rc::clone(self)));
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
        let repository = Rc::clone(&self.repository);
        let runtime = Rc::clone(&self.runtime);
        let desktop = Rc::clone(&self.desktop);
        glib::spawn_future_local(async move {
            let reading =
                read_machine(repository.as_ref(), runtime.as_ref(), desktop.as_ref()).await;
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
            .map(|languages| model_offer(languages, &self.downloads.borrow()))
    }

    /// Ask the store what installing downloads; without its answer the page
    /// says it is not known.
    fn read_sizes(self: &Rc<Self>) {
        let ui = Rc::downgrade(self);
        let runtime = Rc::clone(&self.runtime);
        glib::spawn_future_local(async move {
            let sizes = runtime.download_sizes().await;
            let Some(ui) = ui.upgrade() else {
                return;
            };
            match sizes {
                Ok(sizes) => {
                    ui.downloads.borrow_mut().sizes = sizes;
                    ui.render();
                }
                Err(error) => ui.log(&format!("sizes: {error}")),
            }
        });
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
        let repository = Rc::clone(&self.repository);
        let runtime = Rc::clone(&self.runtime);
        let preferred = self.offer().map(|offer| offer.provider());
        let interval = self.poll_interval.get();
        let previous_owner = self.shortcut.owner();
        glib::spawn_future_local(async move {
            let sleep = |interval| -> std::pin::Pin<Box<dyn Future<Output = ()>>> {
                Box::pin(glib::timeout_future(interval))
            };
            let wait = ActivityWait {
                interval,
                timeout: SNAPD_TIMEOUT,
                sleep: &sleep,
                cancellation,
            };
            let report = {
                let ui = std::rc::Weak::clone(&ui);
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
                runtime.as_ref(),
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
                    ui.announce_failure(gettextrs::gettext("Could not set up Dictation"), &error);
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
        Rc::clone(&self.shortcut)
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

/// Hand the window's focus to the first control of the page just shown, and
/// say which page it is. The navigation view leaves focus on the button that
/// was pressed, which is gone, and Orca 51 does not speak a title change, so
/// without both a screen reader says nothing of the new page.
fn focus_page(navigation: &adw::NavigationView, forward: &gtk::Button) {
    let Some(page) = navigation.visible_page() else {
        return;
    };
    // The view moves focus itself when the transition ends, so ours comes
    // after, not while the page is still sliding in.
    let forward = forward.clone();
    let handler = Rc::new(Cell::new(None));
    handler.set(Some(page.connect_shown({
        let handler = Rc::clone(&handler);
        move |page| {
            if let Some(id) = handler.take() {
                page.disconnect(id);
            }
            // The header bar's Back is not the page; a page with nothing to
            // act on leaves the window's Next, which carries it forward.
            let content = page
                .child()
                .and_then(|toolbar| toolbar.downcast::<adw::ToolbarView>().ok())
                .and_then(|toolbar| toolbar.content());
            if !content.is_some_and(|c| c.child_focus(gtk::DirectionType::TabForward)) {
                forward.grab_focus();
            }
            if myna_freedesktop::bus::a11y_bus_available()
                && let Some(window) = page.root().and_then(|r| r.downcast::<gtk::Window>().ok())
                && let Some(title) = window.title()
                && let Some(focused) = GtkWindowExt::focus(&window)
            {
                // Orca drops an announcement from the window itself as one
                // from a defunct object.
                focused.announce(&title, gtk::AccessibleAnnouncementPriority::Medium);
            }
        }
    })));
}
