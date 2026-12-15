//! GTK/libadwaita wiring for backend pages and the top-level tab bar.
//!
//! This module glues [`BackendController`] to the widgets. It is deliberately
//! thin: no domain decisions live here — the controller decides which pages
//! exist and what data they carry, and this module renders that view.

mod apply;
mod catalog;
mod diagnostics;
#[cfg(test)]
mod narrow_pages;
mod page;
mod switch;
#[cfg(test)]
mod tests;

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use gtk::{gio, glib};
use gtk4 as gtk;
use libadwaita as adw;
use libadwaita::prelude::*;

use crate::active_backend::ActiveBackendController;
use crate::adapters::snap_backend::SnapBackendRepository;
use crate::adapters::snapd_client::UnixSocketSnapdClient;
use crate::adapters::system_configurator::PkexecSystemConfigurator;
use crate::backend_controller::{BackendController, ControllerEvent, DiscoveryRequest};
use crate::command::{CancellationToken, GioCommandRunner};
use crate::diagnostics::{InstalledSnap, REFRESH_DEBOUNCE};
use crate::domain::{ActiveBackendState, ConnectionSnapshot};
use crate::markup::escape_markup;
use crate::operation_gate::OperationCoordinator;
use crate::performance::PerformanceFacts;
use crate::ports::{BackendRepository, SystemConfigurator};
use crate::ui;

use self::apply::{PendingChange, abandon_all_apply_state, cancel_apply_state};
pub(crate) use self::apply::{apply_progress_text, system_error_details, system_failure_summary};
pub use self::catalog::AskRemove;
use self::catalog::{FOLLOW_INTERVAL, ModelInstall, OpenSpeechModels};
use self::diagnostics::problem_from_surface_error;
pub(crate) use self::page::{client_setting_widget_name, spoken_language_group};

pub(crate) fn glib_sleep(
    interval: std::time::Duration,
) -> std::pin::Pin<Box<dyn Future<Output = ()>>> {
    Box::pin(glib::timeout_future(interval))
}

/// What connecting a model makes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Role {
    /// Myna's model: what every setup naming none runs on.
    Myna,
    /// Only the model of the setups naming it.
    Beside,
}

/// A model Model Settings was opened on, and who else runs on it.
struct OpenedModel {
    snap: String,
    shared: Option<String>,
}

pub struct BackendUi {
    /// Where Myna's model is kept; none in tests.
    store: RefCell<Option<gio::Settings>>,
    controller: Rc<BackendController>,
    configurator: Rc<dyn SystemConfigurator>,
    view_stack: adw::ViewStack,
    /// Holds Model Settings' content: the shown backend's page, or a status
    /// page saying why there is none.
    backend_slot: adw::Bin,
    diagnostics_nav: adw::NavigationView,
    overlay: adw::ToastOverlay,
    /// Groups built with General's rows and shown on Model Settings while the
    /// active backend's family takes them: the spoken language.
    follows_model: Vec<FollowsModel>,
    /// General's settings, told what the active backend does by default so
    /// "When to transcribe" can show it.
    client_settings: Option<Rc<crate::myna_settings::MynaSettingsController>>,
    /// The user's languages, most preferred first, once read off the main
    /// thread; no model is recommended until then.
    preferred_languages: RefCell<Option<Vec<String>>>,
    this: std::rc::Weak<Self>,
    /// Told when the models, the one in use or a switch change, so the
    /// setups' model chips follow.
    models_changed: RefCell<Option<Box<dyn Fn()>>>,
    operation_coordinator: OperationCoordinator,
    active_backend: ActiveBackendController,
    diagnostics_page: RefCell<Option<adw::NavigationPage>>,
    /// The one page every backend's settings fill, kept so it stays where it
    /// was scrolled.
    backend_page: ui::BackendPage,
    apply_state: RefCell<BTreeMap<String, PendingChange>>,
    /// The active-backend state Model Settings last rendered.
    shown_state: RefCell<Option<ActiveBackendState>>,
    /// The model a setup opened Model Settings on, which then shows it
    /// instead of Myna's model.
    opened: RefCell<Option<OpenedModel>>,
    backend_tab_shown: std::cell::Cell<bool>,
    installed_snaps: RefCell<Vec<InstalledSnap>>,
    /// Warns when the myna snap is not this build; set by the window.
    version_banner: RefCell<Option<adw::Banner>>,
    inventory_complete: std::cell::Cell<bool>,
    inventory_failure: RefCell<Option<String>>,
    /// The last clock probe and pressure reading. Refreshed with every
    /// discovery, off the main thread, so the page never spins a core itself.
    performance: RefCell<Option<PerformanceFacts>>,
    /// What the machine, the daemon and gnome-shell last said, read on the
    /// blocking pool with the clock probe, since each may wait on D-Bus.
    host: RefCell<Option<HostFacts>>,
    last_diagnostics_refresh: std::cell::Cell<Option<Instant>>,
    /// The Speech Models list while a Plugins page shows it.
    speech_models: RefCell<Option<OpenSpeechModels>>,
    /// Asks before a model is removed that setups use.
    ask_remove: RefCell<Option<AskRemove>>,
    /// Families being installed, which outlive the page.
    model_installs:
        RefCell<std::collections::HashMap<myna_core::language::ModelFamily, ModelInstall>>,
    /// Families snapd is removing.
    model_removals: RefCell<std::collections::HashSet<myna_core::language::ModelFamily>>,
    /// Stop following installs when the window closes; snapd carries on.
    install_cancellation: CancellationToken,
    follow_interval: std::cell::Cell<std::time::Duration>,
    /// Sizes each family's download for the engine its install hook picks.
    nvidia_gpu: bool,
}

impl std::fmt::Debug for BackendUi {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BackendUi").finish_non_exhaustive()
    }
}

/// A group Model Settings shows while the active backend's family `takes` it.
#[derive(Clone)]
pub(crate) struct FollowsModel {
    group: adw::PreferencesGroup,
    takes: fn(myna_core::language::ModelFamily) -> bool,
}

impl FollowsModel {
    pub(crate) fn spoken_language(group: adw::PreferencesGroup) -> Self {
        Self {
            group,
            takes: myna_core::language::ModelFamily::takes_spoken_language,
        }
    }
}

/// General's `GSettings` rows that follow the connected backend.
#[derive(Debug)]
pub struct GeneralSettings {
    pub spoken_language: adw::PreferencesGroup,
    pub controller: Rc<crate::myna_settings::MynaSettingsController>,
}

impl BackendUi {
    pub fn install(
        view_stack: &adw::ViewStack,
        backend_slot: &adw::Bin,
        diagnostics_nav: &adw::NavigationView,
        overlay: &adw::ToastOverlay,
        general_settings: Option<GeneralSettings>,
        diagnostics_page: adw::NavigationPage,
    ) -> Rc<Self> {
        let store = crate::adapters::client_settings::GioClientSettings::open()
            .ok()
            .map(|settings| settings.gio().clone());
        let window: Rc<std::cell::OnceCell<std::rc::Weak<Self>>> = Rc::default();
        let repository: Rc<dyn BackendRepository> = Rc::new(
            SnapBackendRepository::new(
                Arc::new(GioCommandRunner),
                Arc::new(UnixSocketSnapdClient::new()),
            )
            .preferring({
                let window = Rc::clone(&window);
                move || window.get()?.upgrade()?.myna_model()
            }),
        );
        let configurator: Rc<dyn SystemConfigurator> =
            Rc::new(PkexecSystemConfigurator::new(Arc::new(GioCommandRunner)));
        let ui = Self::install_with_ports(
            repository,
            configurator,
            view_stack,
            backend_slot,
            diagnostics_nav,
            overlay,
            general_settings,
            diagnostics_page,
        );
        *ui.store.borrow_mut() = store;
        drop(window.set(Rc::downgrade(&ui)));
        ui.read_preferred_languages(|| {
            myna_core::locale::preferred_languages(&myna_settings::locale::SystemLocale::default())
        });
        ui
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "dependency-injection entry point wiring all GTK widgets and ports"
    )]
    pub(crate) fn install_with_ports(
        repository: Rc<dyn BackendRepository>,
        configurator: Rc<dyn SystemConfigurator>,
        view_stack: &adw::ViewStack,
        backend_slot: &adw::Bin,
        diagnostics_nav: &adw::NavigationView,
        overlay: &adw::ToastOverlay,
        general_settings: Option<GeneralSettings>,
        diagnostics_page: adw::NavigationPage,
    ) -> Rc<Self> {
        let controller = BackendController::new(repository);
        let (follows_model, client_settings) = general_settings
            .map(|settings| {
                (
                    vec![FollowsModel::spoken_language(settings.spoken_language)],
                    settings.controller,
                )
            })
            .unzip();
        let follows_model = follows_model.unwrap_or_default();
        let operation_coordinator = OperationCoordinator::new();
        diagnostics_nav.replace(std::slice::from_ref(&diagnostics_page));
        let ui = Rc::new_cyclic(|this| BackendUi {
            this: std::rc::Weak::clone(this),
            models_changed: RefCell::default(),
            preferred_languages: RefCell::new(None),
            controller,
            configurator,
            view_stack: view_stack.clone(),
            backend_slot: backend_slot.clone(),
            diagnostics_nav: diagnostics_nav.clone(),
            overlay: overlay.clone(),
            follows_model,
            client_settings,
            active_backend: ActiveBackendController::with_coordinator(
                ConnectionSnapshot::new(Vec::new(), ActiveBackendState::Disconnected),
                operation_coordinator.clone(),
            ),
            operation_coordinator,
            diagnostics_page: RefCell::new(Some(diagnostics_page)),
            backend_page: ui::BackendPage::new(),
            apply_state: RefCell::new(BTreeMap::new()),
            shown_state: RefCell::new(None),
            opened: RefCell::new(None),
            backend_tab_shown: std::cell::Cell::new(false),
            installed_snaps: RefCell::new(Vec::new()),
            version_banner: RefCell::default(),
            inventory_complete: std::cell::Cell::new(false),
            inventory_failure: RefCell::new(None),
            performance: RefCell::new(None),
            host: RefCell::new(None),
            last_diagnostics_refresh: std::cell::Cell::new(None),
            speech_models: RefCell::new(None),
            ask_remove: RefCell::new(None),
            model_removals: RefCell::default(),
            model_installs: RefCell::default(),
            store: RefCell::default(),
            install_cancellation: CancellationToken::new(),
            follow_interval: std::cell::Cell::new(FOLLOW_INTERVAL),
            nvidia_gpu: crate::machine::has_nvidia_gpu(),
        });

        ui.connect_view_stack_selection();

        ui.controller.observe({
            let ui = Rc::downgrade(&ui);
            move |event| {
                if let Some(ui) = ui.upgrade() {
                    ui.on_controller_event(event);
                }
            }
        });

        ui.trigger_discovery();

        ui
    }

    /// A toast whose Details button opens the full report.
    fn toast_report(&self, heading: String, summary: String, details: String) {
        let toast = adw::Toast::builder()
            .title(escape_markup(&heading))
            .button_label(gettextrs::gettext("Details"))
            .build();
        toast.connect_button_clicked({
            let overlay = self.overlay.clone();
            move |_| {
                ui::OperationErrorDialog::new(&heading, &summary, &details)
                    .present(Some(overlay.upcast_ref::<gtk::Widget>()));
            }
        });
        self.overlay.add_toast(toast);
    }

    fn connect_view_stack_selection(self: &Rc<Self>) {
        self.view_stack.connect_visible_child_name_notify({
            let ui = Rc::downgrade(self);
            move |stack| {
                let Some(ui) = ui.upgrade() else {
                    return;
                };
                if stack.visible_child_name().as_deref() == Some("diagnostics") {
                    ui.on_diagnostics_page_shown();
                }
            }
        });
    }

    /// The model settings page, pushed over the Dictation tab, was shown or
    /// left: showing reads the model's settings, leaving cancels the read.
    pub fn set_backend_shown(self: &Rc<Self>, shown: bool) {
        let name = self.shown_backend();
        if self.backend_tab_shown.replace(shown) && !shown {
            if let Some(name) = &name {
                self.controller.cancel_page(name);
            }
        }
        if let Some(name) = name.filter(|_| shown) {
            self.trigger_snapshot(&name);
        }
    }

    /// Have Model Settings show `snap`, or Myna's model for none; `shared`
    /// says who else runs on it.
    fn open_model(self: &Rc<Self>, snap: Option<&str>, shared: Option<String>) {
        if let Some(name) = self.shown_backend() {
            self.controller.cancel_page(&name);
        }
        *self.opened.borrow_mut() = snap.map(|snap| OpenedModel {
            snap: snap.to_owned(),
            shared,
        });
        match snap {
            Some(snap) => self.rebuild_backend_page(snap),
            None => {
                *self.shown_state.borrow_mut() = None;
                self.sync_backend_tab();
            }
        }
        if let Some(name) = self
            .shown_backend()
            .filter(|_| self.backend_tab_shown.get())
        {
            self.trigger_snapshot(&name);
        }
    }

    /// The settings window's own actions: `win.setup` reopens the onboarding
    /// wizard over it, and `win.refresh` refreshes the tab on show. Regaining
    /// focus rediscovers the installed models.
    /// Warn on `banner` whenever the myna snap snapd lists is not this build.
    pub fn warn_version_skew_on(self: &Rc<Self>, banner: adw::Banner) {
        banner.set_button_label(Some(&gettextrs::gettext("Details")));
        banner.connect_button_clicked({
            let ui = Rc::downgrade(self);
            move |banner| {
                if let Some(ui) = ui.upgrade() {
                    ui.show_version_skew_details(banner);
                }
            }
        });
        *self.version_banner.borrow_mut() = Some(banner);
        self.show_version_skew();
    }

    fn show_version_skew(&self) {
        let Some(banner) = self.version_banner.borrow().clone() else {
            return;
        };
        let skew = crate::version_skew::skew(env!("MYNA_VERSION"), &self.installed_snaps.borrow());
        if let Some(skew) = &skew {
            banner.set_title(&skew.title());
        }
        banner.set_revealed(skew.is_some());
    }

    /// The full warning with both versions, in a dialog over `banner`.
    fn show_version_skew_details(&self, banner: &adw::Banner) {
        let skew = crate::version_skew::skew(env!("MYNA_VERSION"), &self.installed_snaps.borrow());
        let Some(skew) = skew else { return };
        let dialog = adw::AlertDialog::new(Some(&skew.title()), Some(&skew.text()));
        dialog.add_response("close", &gettextrs::gettext("Close"));
        dialog.set_close_response("close");
        dialog.present(Some(banner));
    }

    pub fn install_window_actions(self: &Rc<Self>, window: &ui::MainWindow) {
        let refresh = gio::SimpleAction::new("refresh", None);
        refresh.connect_activate({
            let ui = Rc::downgrade(self);
            move |_, _| {
                if let Some(ui) = ui.upgrade() {
                    ui.refresh_visible_tab();
                }
            }
        });
        window.add_action(&refresh);

        let setup = gio::SimpleAction::new("setup", None);
        let gate = Rc::new(SetupGate::new(setup.clone()));
        setup.connect_activate({
            let ui = Rc::downgrade(self);
            let window = window.downgrade();
            let gate = Rc::clone(&gate);
            move |_, _| {
                if let (Some(ui), Some(window)) = (ui.upgrade(), window.upgrade()) {
                    ui.open_setup(&gate, &window);
                }
            }
        });
        window.add_action(&setup);

        let report_issue = gio::SimpleAction::new("report-issue", None);
        report_issue.connect_activate({
            let ui = Rc::downgrade(self);
            let window = window.downgrade();
            move |_, _| {
                if let (Some(ui), Some(window)) = (ui.upgrade(), window.upgrade()) {
                    ui.report_issue(&window);
                }
            }
        });
        window.add_action(&report_issue);

        window.connect_is_active_notify({
            let ui = Rc::downgrade(self);
            move |window| {
                if let (true, Some(ui)) = (window.is_active(), ui.upgrade()) {
                    ui.rediscover_on_focus(Instant::now());
                }
            }
        });
    }

    /// Assess the machine and open the wizard on it. Closing the wizard
    /// rediscovers, since it may have connected a backend or restarted the
    /// daemon.
    fn open_setup(self: &Rc<Self>, gate: &Rc<SetupGate>, window: &ui::MainWindow) {
        if self.operation_coordinator.active().is_some() {
            self.overlay.add_toast(adw::Toast::new(&gettextrs::gettext(
                "Wait for the current change to finish.",
            )));
            return;
        }
        let Some(repository) = self.controller.repository().cloned() else {
            return;
        };
        let Some(application) = window
            .application()
            .and_then(|application| application.downcast::<adw::Application>().ok())
        else {
            return;
        };
        gate.set_wizard_open(true);
        let configurator = Rc::clone(&self.configurator);
        let read = self.preferred_languages.borrow().clone();
        let ui = Rc::downgrade(self);
        let gate = Rc::clone(gate);
        let window = window.clone();
        glib::spawn_future_local(async move {
            let desktop = crate::platform::Platform::current().components();
            let components = crate::onboarding_ui::assess_machine(
                repository.as_ref(),
                configurator.as_ref(),
                desktop.as_ref(),
            )
            .await;
            if ui.upgrade().is_none() {
                gate.set_wizard_open(false);
                return;
            }
            let wizard = crate::onboarding_ui::OnboardingUi::present_with_ports(
                &application,
                components,
                repository,
                configurator,
                desktop,
                crate::onboarding_ui::open_settings(),
                move || {
                    read.unwrap_or_else(|| {
                        myna_core::locale::preferred_languages(
                            &myna_settings::locale::SystemLocale::default(),
                        )
                    })
                },
                crate::onboarding_ui::Opener::Settings(window.upcast_ref()),
            );
            wizard.window().connect_close_request(move |_| {
                gate.set_wizard_open(false);
                if let Some(ui) = ui.upgrade() {
                    ui.rediscover();
                }
                glib::Propagation::Proceed
            });
        });
    }

    /// Through the tab's own refresh, so its gating applies: a backend page
    /// refuses while it loads or applies, diagnostics debounce.
    fn refresh_visible_tab(self: &Rc<Self>) {
        match self.view_stack.visible_child_name().as_deref() {
            Some("diagnostics") => self.on_diagnostics_requested(),
            _ if self.backend_tab_shown.get() => {
                if let Some(page) = self.backend_slot.child() {
                    drop(WidgetExt::activate_action(&page, "backend.refresh", None));
                }
            }
            _ => {}
        }
    }

    /// The user may have installed or removed a model in App Center or a
    /// terminal while the window was in the background. Never during an
    /// operation: a switch or apply rediscovers when it completes.
    fn rediscover_on_focus(self: &Rc<Self>, at: Instant) {
        if self.operation_coordinator.active().is_some() {
            return;
        }
        if let Some(request) = self.controller.begin_focus_discovery(at) {
            self.run_discovery(request);
        }
    }

    fn rediscover(self: &Rc<Self>) {
        if !self.controller.discovery_loading() {
            self.trigger_discovery();
        }
    }

    pub fn controller(&self) -> Rc<BackendController> {
        Rc::clone(&self.controller)
    }

    fn on_controller_event(self: &Rc<Self>, event: &ControllerEvent) {
        match event {
            ControllerEvent::DiscoveryStarted => {
                self.inventory_complete.set(false);
                self.rebuild_diagnostics_page();
            }
            ControllerEvent::DiscoveryChanged => {
                self.prune_missing_backends();
                self.sync_active_backend();
                for page in self.controller.pages() {
                    self.rebuild_backend_page(page.identity().snap_name());
                }
                self.rebuild_diagnostics_page();
            }
            ControllerEvent::BackendChanged(identity) => {
                if self.controller.page(identity.snap_name()).is_some() {
                    self.render_models();
                }
                self.rebuild_backend_page(identity.snap_name());
                self.rebuild_diagnostics_page();
            }
            ControllerEvent::DiscoveryFailed(error) => {
                self.rebuild_diagnostics_page();
                // The cause is on the Diagnostics page, rebuilt above.
                glib::g_warning!(
                    crate::LOG_DOMAIN,
                    "discovery failed: {}",
                    crate::diagnostics::redact_text(error.message())
                );
                self.overlay.add_toast(adw::Toast::new(&gettextrs::gettext(
                    "Could not read the installed models.",
                )));
            }
        }
    }

    /// Drops staged-apply state for backends that
    /// disappeared from discovery. Model Settings itself is kept in sync
    /// separately by [`Self::sync_backend_tab`].
    fn prune_missing_backends(self: &Rc<Self>) {
        let known: Vec<String> = self
            .controller
            .pages()
            .iter()
            .map(|page| page.identity().snap_name().to_owned())
            .collect();
        let stale: Vec<String> = self
            .apply_state
            .borrow()
            .keys()
            .filter(|name| !known.contains(*name))
            .cloned()
            .collect();
        for name in stale {
            cancel_apply_state(
                &mut self.apply_state.borrow_mut(),
                &self.operation_coordinator,
                &name,
            );
            self.controller.cancel_page(&name);
        }
    }

    fn trigger_discovery(self: &Rc<Self>) {
        if self.controller.repository().is_none() {
            return;
        }
        let request: DiscoveryRequest = self.controller.begin_discovery();
        self.run_discovery(request);
    }

    /// A quiet (focus) discovery skips the clock probe and the Diagnostics
    /// snapshots, and redraws Diagnostics only when the inventory changed.
    fn run_discovery(self: &Rc<Self>, request: DiscoveryRequest) {
        let Some(repository) = self.controller.repository().cloned() else {
            return;
        };
        let quiet = request.quiet();
        let token = request.token();
        let inventory_token = token.clone();
        let ui = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            // The probe loads a core for a fraction of a second; it runs on
            // the blocking pool alongside the snapd reads, not on this thread.
            let probe =
                (!quiet).then(|| gio::spawn_blocking(crate::performance::performance_facts));
            let host = (!quiet).then(|| gio::spawn_blocking(host_facts));
            let inventory = repository.installed_snaps(inventory_token).await;
            let result = repository.refresh(token).await;
            let performance = match probe {
                Some(probe) => probe.await.ok(),
                None => None,
            };
            let host = match host {
                Some(host) => host.await.ok(),
                None => None,
            };
            if let Some(ui) = ui.upgrade() {
                let accepted = ui.controller.complete_discovery(request, result);
                if !accepted {
                    return;
                }
                // Started after snapd was done, so what it found stands.
                ui.model_installs
                    .borrow_mut()
                    .retain(|_, install| *install != ModelInstall::Confirming);
                ui.render_installs();
                ui.follow_installs_elsewhere();
                if performance.is_some() {
                    *ui.performance.borrow_mut() = performance;
                }
                if host.is_some() {
                    *ui.host.borrow_mut() = host;
                }
                let (snaps, failure) = match inventory {
                    Ok(snaps) => (snaps, None),
                    Err(error) => (Vec::new(), Some(problem_from_surface_error(&error))),
                };
                let changed = *ui.installed_snaps.borrow() != snaps
                    || *ui.inventory_failure.borrow() != failure;
                *ui.installed_snaps.borrow_mut() = snaps;
                *ui.inventory_failure.borrow_mut() = failure;
                ui.show_version_skew();
                ui.inventory_complete.set(true);
                if quiet && !changed {
                    return;
                }
                ui.rebuild_diagnostics_page();
                if !quiet && ui.view_stack.visible_child_name().as_deref() == Some("diagnostics") {
                    for page in ui.controller.pages() {
                        if !page.loading() {
                            ui.trigger_snapshot(page.identity().snap_name());
                        }
                    }
                }
            }
        });
    }

    fn trigger_snapshot(self: &Rc<Self>, snap_name: &str) {
        let Some(repository) = self.controller.repository().cloned() else {
            return;
        };
        let Some(request) = self.controller.begin_snapshot(snap_name) else {
            return;
        };
        let token = request.token();
        let Some(identity) = self
            .controller
            .page(snap_name)
            .map(|page| page.identity().clone())
        else {
            return;
        };
        let ui = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let snapshot = repository.read_snapshot(&identity, token.clone()).await;
            if token.is_cancelled() {
                return;
            }
            if let Some(ui) = ui.upgrade() {
                ui.controller.complete_snapshot(request, snapshot);
            }
        });
    }

    fn on_diagnostics_requested(self: &Rc<Self>) {
        let now = Instant::now();
        if self
            .last_diagnostics_refresh
            .get()
            .is_some_and(|last| now.saturating_duration_since(last) < REFRESH_DEBOUNCE)
        {
            return;
        }
        self.last_diagnostics_refresh.set(Some(now));
        if !self.controller.discovery_loading() {
            self.trigger_discovery();
        }
    }

    pub fn shutdown(&self) {
        // Cancel any in-flight operations. There is no periodic refresh timer
        // to tear down — the UI is fully event-driven.
        abandon_all_apply_state(
            &mut self.apply_state.borrow_mut(),
            &self.operation_coordinator,
        );
        self.active_backend.abandon();
        self.controller.cancel_all();
        self.install_cancellation.cancel();
    }
}

impl Drop for BackendUi {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// `win.setup` is off while its wizard is open.
struct SetupGate {
    action: gio::SimpleAction,
}

impl SetupGate {
    fn new(action: gio::SimpleAction) -> Self {
        Self { action }
    }

    fn set_wizard_open(&self, open: bool) {
        self.action.set_enabled(!open);
    }
}

/// What Diagnostics reads from the machine rather than from discovery.
#[derive(Clone, Debug)]
struct HostFacts {
    system: crate::machine::SystemFacts,
    machine: crate::machine::MachineFacts,
    daemon: Option<crate::machine::ProcessMemory>,
    daemon_report: Option<crate::machine::DaemonReport>,
    desktop: crate::platform::DesktopDiagnostics,
    uses: crate::diagnostics::Uses,
    feeding: Option<std::collections::BTreeSet<String>>,
}

/// Blocks on /proc and on the session bus: only for the blocking pool.
fn host_facts() -> HostFacts {
    let desktop = crate::platform::Platform::current().diagnostics();
    HostFacts {
        system: crate::machine::system_facts(desktop.shell.clone(), Vec::new()),
        machine: crate::machine::machine_facts(),
        daemon: crate::machine::daemon_process(),
        daemon_report: crate::machine::daemon_report(),
        desktop,
        uses: crate::diagnostics::Uses::from_settings(&myna_settings::Settings::load()),
        feeding: UnixSocketSnapdClient::new()
            .content_connections_blocking()
            .ok()
            .map(|connections| connections.feeding_myna()),
    }
}
