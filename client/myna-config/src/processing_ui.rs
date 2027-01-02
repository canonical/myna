//! The dictation setups as a radio list, each saying
//! what it does and whether it runs as things stand. Picking one writes
//! `active-dictation-graph`; every write goes straight to the store, which
//! the daemon reads, and the list follows the store and the daemon's
//! `TextModels` whoever changes them. Activating a row opens the setup
//! editor (`graph_editor_ui`); below the list, the way to the Plugins page.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::Arc;

use gtk4 as gtk;
use gtk4::glib;
use libadwaita as adw;
use libadwaita::prelude::*;

use gio::prelude::SettingsExt;
use myna_graphs::graphs::{Graph, Graphs, Kind};
use myna_graphs::text::Tongue;
use myna_graphs::text_wire::Served;

use crate::ui::installing_text;
use myna_control::command::CancellationToken;
use myna_control::ports::{RuntimeObserver, SystemConfiguratorError};
use myna_control::runtime::PackageRuntime;
use myna_control::step_view::{self, World};
use myna_control::text_install::{self, Standing};

/// What to do to a plugin.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    /// Install these downloads, or with none the add-on alone.
    Install(Vec<String>),
    /// Remove this download, or with none the whole add-on.
    Remove(Option<String>),
    /// Start this add-on's stopped service again.
    Restart,
}

/// How long what the daemon stopped saying is believed to be coming back.
#[cfg(not(test))]
const GRACE: std::time::Duration = std::time::Duration::from_secs(5);
#[cfg(test)]
const GRACE: std::time::Duration = std::time::Duration::from_millis(400);

pub struct ProcessingUi {
    pub(crate) settings: gio::Settings,
    /// The Dictation tab's navigation, and the others that hold setups.
    home: adw::NavigationView,
    navs: RefCell<Vec<adw::NavigationView>>,
    /// The Captions and Transcribe tabs' setup lists.
    tabs: RefCell<Vec<Rc<crate::kind_tabs::Tab>>>,
    pub(crate) overlay: adw::ToastOverlay,
    group: adw::PreferencesGroup,
    /// The note and Cancel for a model switch that waits.
    switch_wait: Rc<crate::switch_wait::SwitchWait>,
    /// The same note on the other tabs' pages.
    other_waits: RefCell<Vec<Rc<crate::switch_wait::SwitchWait>>>,
    rows: RefCell<Vec<adw::ActionRow>>,
    /// What each of `rows` was built from: a row built from the same again
    /// is kept, so a press that began on it still lands.
    row_keys: RefCell<Vec<String>>,
    pub(crate) served: RefCell<Vec<Served>>,
    /// What the daemon said it lost, waiting out [`GRACE`] before it counts.
    pub(crate) settling: RefCell<std::collections::HashMap<&'static str, glib::SourceId>>,
    /// How many times the daemon has been heard of anything.
    #[cfg(test)]
    pub(crate) heard: Cell<u32>,
    /// The speech models that offer a choice of engine, as the daemon
    /// last published them.
    pub(crate) engines: RefCell<Vec<myna_graphs::engines::ModelEngines>>,
    /// The installed voices, as the daemon publishes them.
    pub(crate) voices: RefCell<Vec<myna_core::voice_wire::Voice>>,
    /// Whether the daemon has a speaker identification provider answering;
    /// none while it is away or too old to say.
    pub(crate) diarizing: RefCell<Option<bool>>,
    /// The setup editors open, at most one a tab, the last opened last.
    pub(crate) editors: RefCell<Vec<Rc<crate::graph_editor_ui::Editor>>>,
    /// Each curated provider snap's standing, as snapd last said.
    pub(crate) standings: RefCell<BTreeMap<String, Standing>>,
    /// The add-on being installed or removed; one at a time.
    pub(crate) busy: RefCell<Option<String>>,
    /// The steps whose Install was pressed, each with its add-on's snap:
    /// the rows that show that add-on's download, while others of the same
    /// snap say they are included in it.
    clicked: RefCell<Vec<(String, String)>>,
    /// Whether that change takes something away.
    pub(crate) removing: Cell<bool>,
    /// Changes asked for while `busy` ran, in the order asked: each starts
    /// when the one before it has ended, so no press is dropped.
    pub(crate) queued: RefCell<std::collections::VecDeque<(String, Action)>>,
    /// The percentage of the busy add-on's current download, and the
    /// labels showing it.
    progress: Cell<Option<u8>>,
    meters: RefCell<Vec<glib::WeakRef<gtk::Label>>>,
    pub(crate) managing: RefCell<Option<Rc<crate::plugins_ui::Page>>>,
    /// What tests asked to install or remove, which then goes no further.
    #[cfg(test)]
    pub(crate) requested: RefCell<Vec<(String, Action)>>,
    /// Never shown: every row's radio joins its group, so a lone setup
    /// still draws as a radio.
    radios: gtk::CheckButton,
    /// The speech model snaps Myna is connected to, as snapd last said.
    pub(crate) models: RefCell<Vec<String>>,
    /// The model the daemon says it uses for a setup that names none.
    pub(crate) default_model: RefCell<Option<String>>,
    /// Shows Model Settings; the window sets it.
    open_model: RefCell<Option<OpenModel>>,
    /// Model Settings' installed models, its switch and its installs.
    pub(crate) model_hub: RefCell<Option<std::rc::Weak<dyn ModelHub>>>,
    /// What the daemon says each caption is doing; `None` when it says
    /// nothing (not running, or too old to publish it).
    pub(crate) live: RefCell<Option<Vec<crate::captions_live::Live>>>,
    /// The audio nodes a source chip lists; connected once, at startup.
    sources: RefCell<Option<Rc<dyn myna_control::sources::SourceCatalog>>>,
    /// Each model's name, whether in use and whether switching to, as the
    /// open setup editors last drew them.
    model_summary: RefCell<Vec<(String, bool, bool)>>,
    /// Read-only snapd port wired by the composition root.
    snapd: RefCell<Option<Arc<dyn RuntimeObserver>>>,
    /// Privileged runtime port wired by the composition root.
    runtime: RefCell<Option<Rc<dyn PackageRuntime>>>,
}

impl std::fmt::Debug for ProcessingUi {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProcessingUi").finish_non_exhaustive()
    }
}

/// Shows Model Settings: the page's title and the widget it opens from.
type OpenModel = Box<dyn Fn(&str, &gtk::Widget)>;

/// An installed speech model as Model Settings lists it.
#[derive(Debug)]
pub struct ModelChoice {
    pub snap: String,
    pub name: String,
    /// `myna:backend` is connected to it; several may be.
    pub connected: bool,
    /// Myna's model: what a setup naming none runs on.
    pub in_use: bool,
    /// Myna is connecting it now.
    pub switching: bool,
    /// What its install says while snapd still installs it; it cannot be
    /// chosen until done.
    pub installing: Option<String>,
    /// The recommendation's pill, such as "Best for Deutsch".
    pub best: Option<String>,
}

/// What Model Settings offers the setup editor's model chips: the same
/// list, the same switch and the Speech Models of the Plugins page.
pub trait ModelHub {
    /// Installed models, the recommended first.
    fn choices(&self) -> Vec<ModelChoice>;
    /// Make `snap` Myna's model, as picking its row on Model Settings does,
    /// connecting it beside the others if it is not.
    fn switch_to(&self, snap: &str);
    /// Connect `snap` beside the others for the setups naming it; Myna's
    /// model stays.
    fn connect(&self, snap: &str);
    /// Give up on the switch in progress, which may be waiting on a
    /// password prompt nobody answers.
    fn cancel_switch(&self) {}
    /// The list of every speech model with its install and remove
    /// controls, kept current while it lives; `ask` is told before one is
    /// removed.
    fn speech_models(&self, ask: crate::backend_ui::AskRemove) -> Option<crate::ui::SpeechModels>;
    /// What Manage Speech Models says under it: a better model, an install.
    fn hint(&self) -> Option<String>;
    /// Read and write the settings through `store`, the handle the setups
    /// use: keyfile handles on one file each write the whole of what they
    /// last read, so two would undo each other's writes.
    fn use_store(&self, _store: &gio::Settings) {}
    /// Keep Diagnostics current when the daemon's on-demand features arrive.
    fn set_features(&self, _features: Option<myna_graphs::features::Features>) {}
    /// Have Model Settings show `snap`, or Myna's model for none, and say
    /// `shared` about who else runs on it.
    fn show_model(&self, _snap: Option<&str>, _shared: Option<String>) {}
}

impl ProcessingUi {
    /// Add the setups to the Dictation tab's `page`, pushing their
    /// subpages on `nav`; following `settings` and the daemon.
    #[expect(
        clippy::too_many_lines,
        reason = "pre-existing long function; tracked for burn-down in split-config-monoliths-and-tighten-layering"
    )]
    pub fn install(
        nav: &adw::NavigationView,
        page: &adw::PreferencesPage,
        overlay: &adw::ToastOverlay,
        settings: gio::Settings,
    ) -> Rc<Self> {
        let group = adw::PreferencesGroup::builder()
            .title(gettextrs::gettext("What Myna does to your words"))
            .description(gettextrs::gettext("Choose how Myna treats your words."))
            .build();
        let hub_for_cancel: Rc<RefCell<std::rc::Weak<Self>>> = Rc::default();
        let switch_wait = crate::switch_wait::SwitchWait::new({
            let ui = Rc::clone(&hub_for_cancel);
            move || {
                if let Some(hub) = ui.borrow().upgrade().and_then(|ui| ui.model_hub()) {
                    hub.cancel_switch();
                }
            }
        });
        page.add(switch_wait.group());
        page.add(&group);
        let ui = Rc::new(Self {
            settings,
            home: nav.clone(),
            navs: RefCell::new(vec![nav.clone()]),
            tabs: RefCell::default(),
            overlay: overlay.clone(),
            group,
            switch_wait,
            other_waits: RefCell::default(),
            rows: RefCell::default(),
            row_keys: RefCell::default(),
            served: RefCell::default(),
            settling: RefCell::default(),
            #[cfg(test)]
            heard: Cell::default(),
            engines: RefCell::default(),
            voices: RefCell::default(),
            diarizing: RefCell::default(),
            editors: RefCell::default(),
            standings: RefCell::default(),
            busy: RefCell::default(),
            clicked: RefCell::default(),
            removing: Cell::default(),
            queued: RefCell::default(),
            progress: Cell::default(),
            meters: RefCell::default(),
            managing: RefCell::default(),
            #[cfg(test)]
            requested: RefCell::default(),
            radios: gtk::CheckButton::new(),
            models: RefCell::default(),
            default_model: RefCell::default(),
            open_model: RefCell::default(),
            model_hub: RefCell::default(),
            live: RefCell::default(),
            sources: RefCell::default(),
            model_summary: RefCell::default(),
            snapd: RefCell::default(),
            runtime: RefCell::default(),
        });
        *hub_for_cancel.borrow_mut() = Rc::downgrade(&ui);
        ui.group
            .set_header_suffix(Some(&crate::add_setup_ui::button(&ui, Kind::Dictation)));
        #[cfg(not(test))]
        Self::connect_sources(&ui);
        let more = adw::PreferencesGroup::new();
        let plugins = adw::ActionRow::builder()
            .title(gettextrs::gettext("Plugins"))
            .subtitle(gettextrs::gettext(
                "What steps can be added, and the memory models use",
            ))
            .activatable(true)
            .build();
        let arrow = crate::ui::chevron();
        arrow.set_accessible_role(gtk::AccessibleRole::Presentation);
        plugins.add_suffix(&arrow);
        plugins.connect_activated({
            let ui = Rc::downgrade(&ui);
            move |_| {
                if let Some(ui) = ui.upgrade() {
                    crate::plugins_ui::open(&ui, None);
                }
            }
        });
        more.add(&plugins);
        page.add(&more);
        // Where a pill goes depends on the text size.
        if let Some(display) = gtk::Settings::default() {
            display.connect_gtk_xft_dpi_notify({
                let ui = Rc::downgrade(&ui);
                move |_| {
                    if let Some(ui) = ui.upgrade() {
                        ui.refresh();
                    }
                }
            });
        }
        myna_settings::graphs::on_change_event(&ui.settings, {
            let ui = Rc::downgrade(&ui);
            move |_| {
                if let Some(ui) = ui.upgrade() {
                    ui.refresh();
                    ui.bind_setup_keys(true);
                }
            }
        });
        crate::captions_live::follow({
            let ui = Rc::downgrade(&ui);
            move |live| {
                if let Some(ui) = ui.upgrade() {
                    ui.set_live(live);
                }
            }
        });
        myna_control::text_models::follow({
            let ui = Rc::downgrade(&ui);
            move |served| {
                if let Some(ui) = ui.upgrade() {
                    let gone = served.is_empty();
                    ui.hear("served", |ui| &ui.served, served, gone);
                }
            }
        });
        myna_control::text_models::follow_property("Voices", {
            let ui = Rc::downgrade(&ui);
            move |json| {
                if let Some(ui) = ui.upgrade() {
                    let voices = crate::voice_row::parse(json.as_deref());
                    let gone = voices.is_empty();
                    ui.hear("voices", |ui| &ui.voices, voices, gone);
                }
            }
        });
        myna_control::text_models::follow_property("Features", {
            let ui = Rc::downgrade(&ui);
            move |json| {
                if let Some(ui) = ui.upgrade() {
                    if let Some(hub) = ui.model_hub() {
                        hub.set_features(
                            json.as_deref()
                                .and_then(|json| serde_json::from_str(json).ok()),
                        );
                    }
                    let diarizing = crate::diarization_row::parse(json.as_deref());
                    let gone = diarizing.is_none();
                    ui.hear("diarizing", |ui| &ui.diarizing, diarizing, gone);
                }
            }
        });
        myna_control::text_models::follow_property("ModelEngines", {
            let ui = Rc::downgrade(&ui);
            move |json| {
                if let Some(ui) = ui.upgrade() {
                    let engines = myna_control::engine_row::parse(json.as_deref());
                    if *ui.engines.borrow() != engines {
                        *ui.engines.borrow_mut() = engines;
                        ui.refresh();
                    }
                }
            }
        });
        ui.refresh();
        ui.bind_setup_keys(false);
        ui.rediscover();
        ui
    }

    /// The navigation of the tab the user is on: pages pushed from a
    /// setup go over that tab, whichever one it is.
    pub(crate) fn nav(&self) -> adw::NavigationView {
        let navs = self.navs.borrow();
        navs.iter()
            .find(|nav| nav.is_mapped())
            .unwrap_or(&self.home)
            .clone()
    }

    /// Whether `page` is on any tab's stack.
    pub(crate) fn pushed(&self, page: &adw::NavigationPage) -> bool {
        self.navs.borrow().iter().any(|nav| {
            let stack = nav.navigation_stack();
            (0..stack.n_items()).any(|i| stack.item(i).as_ref() == Some(page.upcast_ref()))
        })
    }

    /// The setup editor opened last.
    pub(crate) fn editor(&self) -> Option<Rc<crate::graph_editor_ui::Editor>> {
        self.editors.borrow().last().cloned()
    }

    /// Pop `page`, and what was pushed over it, off the tab that holds it.
    pub(crate) fn close(&self, page: &adw::NavigationPage) {
        let navs = self.navs.borrow().clone();
        for nav in navs {
            let stack = nav.navigation_stack();
            let held =
                (1..stack.n_items()).find(|&i| stack.item(i).as_ref() == Some(page.upcast_ref()));
            let under = held
                .and_then(|i| stack.item(i - 1))
                .and_downcast::<adw::NavigationPage>();
            if let Some(under) = under {
                nav.pop_to_page(&under);
            }
        }
    }

    /// A note and Cancel for a page of another tab, kept current like the
    /// Dictation page's.
    pub(crate) fn switch_wait_for_page(self: &Rc<Self>) -> Rc<crate::switch_wait::SwitchWait> {
        let ui = Rc::downgrade(self);
        let wait = crate::switch_wait::SwitchWait::new(move || {
            if let Some(hub) = ui.upgrade().and_then(|ui| ui.model_hub()) {
                hub.cancel_switch();
            }
        });
        self.other_waits.borrow_mut().push(Rc::clone(&wait));
        wait
    }

    /// Hold a tab of setups whose pages push on `nav`.
    pub(crate) fn add_tab(&self, nav: &adw::NavigationView, tab: Rc<crate::kind_tabs::Tab>) {
        self.navs.borrow_mut().push(nav.clone());
        self.tabs.borrow_mut().push(tab);
    }

    pub(crate) fn toast(&self, toast: adw::Toast) {
        self.overlay.add_toast(toast);
    }

    pub(crate) fn root(&self) -> Option<gtk::Root> {
        self.overlay.root()
    }

    /// Give the desktop the shortcuts the setups' own keys ask for, and
    /// take away those no setup stores any more. `say` toasts a failure.
    fn bind_setup_keys(&self, say: bool) {
        let Some(desktop) = crate::platform::Platform::current().activation() else {
            return;
        };
        let failed = myna_control::setup_keys::reconcile_stored(desktop.as_ref(), &self.settings);
        if !failed.is_empty() {
            glib::g_warning!(crate::LOG_DOMAIN, "shortcuts not set for {failed:?}");
            if say {
                self.overlay
                    .add_toast(crate::ui::error_toast(&gettextrs::gettext(
                        "Could not set up the shortcut",
                    )));
            }
        }
    }

    /// Wire the snapd observer and system runtime ports from the
    /// composition root, then start the initial snapd refresh.
    pub(crate) fn set_ports(
        self: &Rc<Self>,
        snapd: Arc<dyn RuntimeObserver>,
        runtime: Rc<dyn PackageRuntime>,
    ) {
        *self.snapd.borrow_mut() = Some(snapd);
        *self.runtime.borrow_mut() = Some(runtime);
        self.read_standings();
    }

    /// Ask snapd where each curated provider snap stands, then show it.
    pub fn read_standings(self: &Rc<Self>) {
        if cfg!(test) {
            return;
        }
        let Some(snapd) = self.snapd.borrow().clone() else {
            return;
        };
        let ui = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let token = CancellationToken::new();
            let installed = snapd.installed_components(token.clone()).await;
            let connections = snapd.provider_standing(token.clone()).await;
            let network = match snapd.network_providers(token).await {
                Ok(names) => names,
                Err(err) => {
                    glib::g_warning!(crate::LOG_DOMAIN, "failed to read network snaps: {err}");
                    std::collections::BTreeSet::new()
                }
            };
            let Some(ui) = ui.upgrade() else { return };
            match (installed, connections) {
                (Ok(installed), Ok(connections)) => {
                    let models = connections.speech_models();
                    ui.set_default_model(connections.default_speech().map(str::to_owned));
                    ui.set_models(models);
                    let standings = text_install::standings(&installed, &connections, &network);
                    if *ui.standings.borrow() != standings {
                        *ui.standings.borrow_mut() = standings;
                        ui.refresh();
                    }
                }
                (Err(e), _) | (_, Err(e)) => {
                    glib::g_message!(crate::LOG_DOMAIN, "providers not read: {e}");
                }
            }
        });
    }

    /// The model the daemon resolves when none is chosen, as it reports it.
    pub(crate) fn set_default_model(self: &Rc<Self>, model: Option<String>) {
        if *self.default_model.borrow() != model {
            *self.default_model.borrow_mut() = model;
            crate::graph_editor_ui::refresh(self);
        }
    }

    /// The model a setup that names none, with none chosen, is transcribed
    /// by: the one the daemon reports, else the only one served. With several
    /// and no report the daemon refuses to guess, so there is none.
    pub(crate) fn unchosen_model(&self, models: &[String]) -> Option<String> {
        self.default_model
            .borrow()
            .clone()
            .or_else(|| match models {
                [only] => Some(only.clone()),
                _ => None,
            })
    }

    /// Keep every open model-dependent page current after connection discovery.
    pub(crate) fn set_models(self: &Rc<Self>, models: Vec<String>) {
        if *self.models.borrow() != models {
            *self.models.borrow_mut() = models;
            crate::plugins_ui::refresh(self);
            crate::graph_editor_ui::refresh(self);
        }
    }

    pub fn busy(&self) -> bool {
        self.busy.borrow().is_some()
    }

    pub fn busy_with(&self, snap: &str) -> bool {
        self.busy.borrow().as_deref() == Some(snap)
    }

    /// Whether a change to `snap` waits for the one running.
    pub fn queued_for(&self, snap: &str) -> bool {
        self.queued
            .borrow()
            .iter()
            .any(|(queued, _)| queued == snap)
    }

    /// Whether `snap`'s row shows progress rather than its buttons: its
    /// change runs or waits.
    pub fn working_on(&self, snap: &str) -> bool {
        self.busy_with(snap) || self.queued_for(snap)
    }

    /// What the row of `step`, served by add-on `snap`, shows while a change
    /// to the add-on runs or waits: the download on the row that was
    /// pressed, a quiet note on the others. None when no change does.
    pub fn step_status(&self, snap: &str, step: &str) -> Option<gtk::Widget> {
        if !self.working_on(snap) {
            return None;
        }
        let clicked = self.clicked.borrow();
        let mut pressed = clicked.iter().filter(|(of, _)| of == snap).peekable();
        if pressed.peek().is_none() || pressed.any(|(_, name)| name == step) {
            return Some(self.status_for(snap));
        }
        let note = gtk::Label::new(Some(&gettextrs::gettext("Included in the download")));
        note.add_css_class("caption");
        note.add_css_class("dim-label");
        note.set_xalign(1.0);
        note.set_wrap(true);
        Some(note.upcast())
    }

    /// What `snap`'s row shows while a change to it runs or waits.
    pub fn status_for(&self, snap: &str) -> gtk::Widget {
        if self.busy_with(snap) {
            return self.meter().upcast();
        }
        let label = gtk::Label::new(Some(&gettextrs::gettext("Waiting for the other change")));
        label.add_css_class("caption");
        label.add_css_class("dim-label");
        label.set_xalign(1.0);
        // One line while there is room, as "Installing..." is; wrapping
        // only when narrow. The room is the page's, not the row's: a row
        // is as wide as its wrapped content asks, so a row-width test
        // never lets a wrapped note widen it.
        label.set_wrap(true);
        label.add_tick_callback(|label, _| {
            let room = label
                .ancestor(adw::Clamp::static_type())
                .or_else(|| label.root().map(Cast::upcast))
                .map_or(0, |widget| widget.width());
            if room > 0 {
                label.set_wrap(room < crate::ui::narrow::NARROW_ROW);
            }
            glib::ControlFlow::Continue
        });
        label.upcast()
    }

    /// The running change ended: the next asked for, if any.
    pub(crate) fn finished(&self) -> Option<(String, Action)> {
        let ended = self.busy.borrow_mut().take();
        self.clicked
            .borrow_mut()
            .retain(|(snap, _)| Some(snap) != ended.as_ref());
        self.queued.borrow_mut().pop_front()
    }

    /// `action` on `snap` is the running change from here on.
    pub(crate) fn begin(&self, snap: &str, action: &Action) {
        *self.busy.borrow_mut() = Some(snap.to_owned());
        self.removing.set(matches!(action, Action::Remove(_)));
        self.progress.set(None);
    }

    /// What a change under way shows: that it removes, or how much of its
    /// current download has arrived, while one runs, and a spinner.
    pub fn meter(&self) -> gtk::Box {
        let text = if self.removing.get() {
            gettextrs::gettext("Removing…")
        } else {
            installing_text(self.progress.get())
        };
        let label = gtk::Label::new(Some(&text));
        label.add_css_class("caption");
        label.add_css_class("numeric");
        label.add_css_class("dim-label");
        self.meters.borrow_mut().push(label.downgrade());
        let meter = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        meter.append(&label);
        meter.append(&gtk::Spinner::builder().spinning(true).build());
        meter
    }

    fn set_progress(&self, percent: Option<u8>) {
        if self.progress.replace(percent) == percent {
            return;
        }
        let text = installing_text(percent);
        self.meters.borrow_mut().retain(|label| {
            let Some(label) = label.upgrade() else {
                return false;
            };
            label.set_label(&text);
            true
        });
    }

    /// Follow snapd's download while `snap` installs, whether snapd was
    /// asked as the user or by the root set-up.
    fn watch_progress(self: &Rc<Self>, snap: String) {
        let Some(runtime) = self.runtime.borrow().clone() else {
            return;
        };
        let ui = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let mut meter = text_install::Meter::new();
            loop {
                crate::backend_ui::glib_sleep(std::time::Duration::from_millis(500)).await;
                let changes = runtime.activity_in_progress(CancellationToken::new()).await;
                let Some(ui) = ui.upgrade().filter(|ui| ui.busy_with(&snap)) else {
                    return;
                };
                let percent = meter.read(changes.as_deref().ok(), &snap, std::time::Instant::now());
                ui.set_progress(percent);
            }
        });
    }

    /// Whether the add-on `snap` is installed and Myna is connected to it.
    pub fn has_addon(&self, snap: &str) -> bool {
        let standings = self.standings.borrow();
        standings
            .get(snap)
            .is_some_and(|s| s.installed && s.connected)
    }

    pub fn run_install(self: &Rc<Self>, step: &str, install: myna_control::graph_edit::Install) {
        self.clicked
            .borrow_mut()
            .push((install.provider.clone(), step.to_owned()));
        self.change_addon(&install.provider, Action::Install(install.components));
    }

    /// Install or remove part of the add-on `snap`. One prompt; a
    /// dismissed one changes nothing and says nothing. Asked while another
    /// change runs, it waits its turn.
    pub fn change_addon(self: &Rc<Self>, snap: &str, action: Action) {
        if self.busy() {
            glib::g_message!(
                crate::LOG_DOMAIN,
                "plugins: {snap} {action:?} waits for {:?}",
                self.busy.borrow()
            );
            self.queued
                .borrow_mut()
                .push_back((snap.to_owned(), action));
            self.refresh();
            return;
        }
        #[cfg(test)]
        self.requested.borrow_mut().push((snap.to_owned(), action));
        #[cfg(not(test))]
        self.run_change(snap, action);
    }

    #[cfg_attr(
        test,
        expect(
            dead_code,
            reason = "unit tests record requested actions instead of driving snapd"
        )
    )]
    fn run_change(self: &Rc<Self>, snap: &str, action: Action) {
        let Some(runtime) = self.runtime.borrow().clone() else {
            glib::g_message!(
                crate::LOG_DOMAIN,
                "plugins: {snap} {action:?} dropped, no runtime yet"
            );
            return;
        };
        glib::g_message!(crate::LOG_DOMAIN, "plugins: {snap} {action:?} starts");
        self.begin(snap, &action);
        if matches!(action, Action::Install(_)) {
            self.watch_progress(snap.to_owned());
        }
        self.refresh();
        let standing = self
            .standings
            .borrow()
            .get(snap)
            .copied()
            .unwrap_or_default();
        let (ui, snap) = (Rc::downgrade(self), snap.to_owned());
        glib::spawn_future_local(async move {
            let follow = myna_control::provider_install::Follow {
                interval: std::time::Duration::from_secs(1),
                sleep: &crate::backend_ui::glib_sleep,
                cancellation: CancellationToken::new(),
            };
            let dictating = async {
                let state = myna_control::text_models::state().await;
                state.is_some_and(|state| text_install::dictating(&state))
            };
            let (outcome, heading) = match &action {
                Action::Install(components) => (
                    text_install::install(
                        runtime.as_ref(),
                        &snap,
                        components,
                        standing,
                        &follow,
                        dictating,
                    )
                    .await,
                    // TRANSLATORS: {addon} is a set of steps, such as "Translation".
                    gettextrs::gettext("Could not install {addon}"),
                ),
                Action::Restart => (
                    {
                        let outcome = text_install::restart(
                            runtime.as_ref(),
                            &snap,
                            follow.cancellation.clone(),
                        )
                        .await;
                        if outcome.is_ok() {
                            // The row clears when a scan finds the provider; until
                            // then it keeps its spinner.
                            crate::diarization_row::await_provider(
                                || {
                                    ui.upgrade()
                                        .is_some_and(|ui| *ui.diarizing.borrow() == Some(true))
                                },
                                myna_control::text_models::scan,
                                follow.sleep,
                            )
                            .await;
                        }
                        outcome
                    },
                    // TRANSLATORS: {addon} is a set of steps, such as "Translation".
                    gettextrs::gettext("Could not restart {addon}"),
                ),
                Action::Remove(component) => (
                    text_install::remove(
                        runtime.as_ref(),
                        &snap,
                        component.as_deref(),
                        &follow,
                        dictating,
                    )
                    .await,
                    // TRANSLATORS: {addon} is a set of steps, such as "Translation".
                    gettextrs::gettext("Could not remove {addon}"),
                ),
            };
            let Some(ui) = ui.upgrade() else { return };
            if let (Ok(()), Action::Remove(component)) = (&outcome, &action) {
                ui.forget_removed(&snap, component.as_deref());
            }
            ui.concluded(&snap, &heading, outcome);
        });
    }

    /// What the daemon serves no longer holds what was just removed, though
    /// it says so only after it restarts and scans: until then a question
    /// of what a removal breaks would count the models already gone.
    pub(crate) fn forget_removed(&self, snap: &str, component: Option<&str>) {
        let left = myna_control::addons::without(&self.served.borrow(), snap, component);
        *self.served.borrow_mut() = left;
    }

    /// The running change ended with `outcome`: say so when it failed,
    /// read what snapd and the daemon say now, and start the next change
    /// asked for meanwhile, whether or not this one worked.
    pub(crate) fn concluded(
        self: &Rc<Self>,
        snap: &str,
        heading: &str,
        outcome: Result<(), SystemConfiguratorError>,
    ) {
        let next = self.finished();
        glib::g_message!(
            crate::LOG_DOMAIN,
            "plugins: {snap} ended {}",
            if outcome.is_ok() {
                "ok"
            } else {
                "with an error"
            }
        );
        match outcome {
            Ok(()) | Err(SystemConfiguratorError::Cancelled) => {}
            Err(error) => {
                glib::g_message!(crate::LOG_DOMAIN, "add-on {snap} failed: {error}");
                let name = match myna_control::addons::addon(snap) {
                    Some(addon) => gettextrs::gettext(&addon.name),
                    None if snap == myna_control::voices::SNAP => {
                        gettextrs::gettext("Piper Voices")
                    }
                    None if snap == crate::diarization_row::SNAP => {
                        gettextrs::gettext("Speaker identification")
                    }
                    None => snap.to_owned(),
                };
                self.toast_report(
                    heading.replace("{addon}", &name),
                    match self.runtime.borrow().as_deref() {
                        Some(runtime) => {
                            crate::backend_ui::install_failure_summary(runtime, &error)
                        }
                        None => crate::backend_ui::system_failure_summary(&error),
                    },
                    myna_control::failure::system_error_details(&error),
                );
            }
        }
        self.refresh();
        self.read_standings();
        myna_control::text_models::scan();
        if let Some((snap, action)) = next {
            self.change_addon(&snap, action);
        }
    }

    /// Read again what snapd and the daemon's providers say, for a change
    /// made elsewhere: the window calls it whenever it regains focus.
    pub fn rediscover(self: &Rc<Self>) {
        self.read_standings();
        myna_control::text_models::scan();
    }

    /// A toast whose Details button opens the full report.
    fn toast_report(&self, heading: String, summary: String, details: String) {
        crate::ui::report_toast(&self.overlay, heading, summary, details);
    }

    /// Whether any of `snaps` can reach the internet.
    pub fn reaches_network<'a>(&self, mut snaps: impl Iterator<Item = &'a String>) -> bool {
        let standings = self.standings.borrow();
        snaps.any(|snap| standings.get(snap).is_some_and(|s| s.network))
    }

    /// Newer setups are opaque: show this instead of editing controls.
    pub(crate) fn newer_setups_notice(&self) -> Option<String> {
        myna_settings::graphs::newer_version(&self.settings).map(|_| {
            gettextrs::gettext(
                "These setups come from a newer version of Myna. Update Myna Settings to edit them.",
            )
        })
    }

    pub fn processing(&self) -> Graphs {
        myna_settings::graphs::read(&self.settings)
    }

    /// Store `processing`; the views follow once the store has it.
    pub fn write(&self, processing: &Graphs) {
        if let Err(e) = myna_settings::graphs::write(processing, &self.settings) {
            glib::g_warning!(crate::LOG_DOMAIN, "graphs not saved: {e}");
            self.overlay
                .add_toast(crate::ui::error_toast(&gettextrs::gettext(
                    "Could not save the change",
                )));
        }
    }

    /// The type of the dictated text, as the daemon reads it.
    pub fn dictated(&self) -> Tongue {
        let language = self.settings.string(myna_settings::settings::KEY_LANGUAGE);
        myna_settings::language::dictated(Some(language.as_str()).filter(|l| !l.is_empty()))
    }

    /// What `graph`'s steps read: what its speech model hears, for captions.
    pub fn hearing(&self, graph: &Graph, world: &World) -> step_view::Hearing {
        let setting = self.settings.string(myna_settings::settings::KEY_LANGUAGE);
        let snap = crate::graphs_ui::model_snap(self, graph, &[]);
        step_view::hearing(
            graph.kind,
            snap.as_deref(),
            Some(graph.language.as_str()).filter(|l| !l.is_empty()),
            Some(setting.as_str()).filter(|l| !l.is_empty()),
            world,
        )
    }

    /// What can be offered: what is served, then the catalog's rest.
    pub fn world(&self) -> World {
        World::new(&myna_control::addons::merged(&self.served.borrow()))
    }

    /// Have the window show Model Settings with `open`, given the page's
    /// title and the widget it was opened from.
    pub fn set_open_model(&self, open: impl Fn(&str, &gtk::Widget) + 'static) {
        *self.open_model.borrow_mut() = Some(Box::new(open));
    }

    pub fn set_model_hub(&self, hub: std::rc::Weak<dyn ModelHub>) {
        if let Some(hub) = hub.upgrade() {
            hub.use_store(&self.settings);
        }
        *self.model_hub.borrow_mut() = Some(hub);
    }

    /// Take in what the daemon says of `what`. Its saying nothing is held
    /// for [`GRACE`] first: a daemon that restarts says nothing and then
    /// everything again, and the pages must keep the widgets a press began
    /// on through it.
    pub(crate) fn hear<T: PartialEq + 'static>(
        self: &Rc<Self>,
        what: &'static str,
        slot: fn(&Self) -> &RefCell<T>,
        new: T,
        gone: bool,
    ) {
        #[cfg(test)]
        self.heard.set(self.heard.get() + 1);
        if let Some(waiting) = self.settling.borrow_mut().remove(what) {
            waiting.remove();
        }
        if *slot(self).borrow() == new {
            return;
        }
        if !gone {
            *slot(self).borrow_mut() = new;
            self.refresh();
            return;
        }
        let ui = Rc::downgrade(self);
        let id = glib::timeout_add_local_once(GRACE, move || {
            let Some(ui) = ui.upgrade() else { return };
            ui.settling.borrow_mut().remove(what);
            *slot(&ui).borrow_mut() = new;
            ui.refresh();
        });
        self.settling.borrow_mut().insert(what, id);
    }

    /// The models or the one in use changed: redraw open setup editors when
    /// what their chips show did, not on every install percentage.
    pub fn models_changed(self: &Rc<Self>) {
        let Some(hub) = self.model_hub() else { return };
        let choices = hub.choices();
        let switching = choices.iter().any(|c| c.switching);
        self.switch_wait.set_switching(switching);
        for wait in self.other_waits.borrow().iter() {
            wait.set_switching(switching);
        }
        let summary: Vec<_> = choices
            .into_iter()
            .map(|c| (c.snap, c.in_use, c.switching))
            .collect();
        if *self.model_summary.borrow() != summary {
            *self.model_summary.borrow_mut() = summary;
            crate::graph_editor_ui::refresh(self);
            crate::plugins_ui::refresh(self);
        }
    }

    /// Take the daemon's word on the captions; the views follow when it
    /// differs from the last.
    pub(crate) fn set_live(self: &Rc<Self>, live: Option<Vec<crate::captions_live::Live>>) {
        if *self.live.borrow() != live {
            *self.live.borrow_mut() = live;
            self.refresh();
        }
    }

    /// The line under a captions setup's name now.
    pub(crate) fn captions_status(&self, graph: &Graph) -> String {
        let on = crate::captions_live::enabled(&self.settings).contains(&graph.id);
        crate::captions_live::status_line(graph, on, self.live.borrow().as_deref())
    }

    /// Why the daemon cannot save captions setup `graph`'s File output, as
    /// it last said.
    pub(crate) fn captions_save(&self, graph: &Graph) -> Option<String> {
        let live = self.live.borrow();
        let said = live.as_ref()?.iter().find(|l| l.id == graph.id)?;
        Some(said.save.clone()).filter(|why| !why.is_empty())
    }

    /// Where the source chips find the audio nodes to list.
    pub fn set_source_catalog(&self, catalog: Rc<dyn myna_control::sources::SourceCatalog>) {
        *self.sources.borrow_mut() = Some(catalog);
    }

    /// Connect to the sound server for the source chips, off the startup
    /// path. Without one every chip lists only what it stores.
    #[cfg(not(test))]
    fn connect_sources(ui: &Rc<Self>) {
        glib::idle_add_local_once({
            let ui = Rc::downgrade(ui);
            move || {
                let Some(ui) = ui.upgrade() else { return };
                #[cfg(debug_assertions)]
                if let Some(rig) = myna_control::sources::rig_catalog() {
                    ui.set_source_catalog(Rc::from(rig));
                    return;
                }
                if let Some(real) = myna_control::sources::PipeWireCatalog::connect() {
                    ui.set_source_catalog(Rc::new(real));
                }
            }
        });
    }

    /// The audio nodes now; `None` when there is no sound server to ask.
    pub fn source_nodes(&self) -> Option<Vec<myna_audio::AudioNode>> {
        self.sources.borrow().as_ref()?.nodes()
    }

    pub fn model_hub(&self) -> Option<Rc<dyn ModelHub>> {
        self.model_hub.borrow().as_ref()?.upgrade()
    }

    /// Show the settings of the model setup `id` runs on, which is `own`
    /// or, naming none, Myna's. `from` is the widget that asked, over
    /// whose setup the page opens.
    pub fn open_model(&self, id: &str, own: Option<&str>, from: &gtk::Widget) {
        let Some(hub) = self.model_hub() else {
            return;
        };
        let choices = hub.choices();
        let mine = choices.iter().find(|c| c.in_use).map(|c| c.snap.as_str());
        let snap = own.or(mine);
        let runs_on = |graph: &Graph| graph.model.provider.as_deref().or(mine) == snap;
        let others: Vec<String> = self
            .processing()
            .graphs
            .iter()
            .filter(|graph| graph.id != id && snap.is_some() && runs_on(graph))
            .map(|graph| graph.name.clone())
            .collect();
        let shared = (!others.is_empty()).then(|| {
            let frame = gettextrs::gettext(
                "Also used by {setups}. Its settings belong to the model and apply to every setup using it.",
            );
            frame.replace("{setups}", &others.join(", "))
        });
        hub.show_model(snap, shared);
        let name = choices
            .iter()
            .find(|c| Some(c.snap.as_str()) == snap)
            .map(|c| c.name.clone());
        let title = match name {
            // TRANSLATORS: the title of a speech model's settings page; {model} is its name.
            Some(name) => gettextrs::gettext("{model} Settings").replace("{model}", &name),
            None => gettextrs::gettext("Model Settings"),
        };
        if let Some(open) = self.open_model.borrow().as_ref() {
            open(&title, from);
        }
    }

    /// The installed speech models, Myna's recommendation first.
    pub(crate) fn installed_models(&self) -> Vec<String> {
        self.model_hub().map_or_else(Vec::new, |hub| {
            hub.choices()
                .into_iter()
                .filter(|c| c.installing.is_none())
                .map(|c| c.snap)
                .collect()
        })
    }

    /// Add a setup of `kind` from scratch, filled in so that it can run as
    /// created, and open it.
    pub(crate) fn add_graph(self: &Rc<Self>, kind: Kind) {
        let mut processing = self.processing();
        let id = glib::uuid_string_random().to_string();
        let name = match kind {
            Kind::Captions => gettextrs::gettext("New caption setup"),
            Kind::Dictation | Kind::File => gettextrs::gettext("New setup"),
        };
        let nodes = self.source_nodes();
        let graph = myna_control::setup_start::scratch(
            kind,
            &id,
            &name,
            nodes.as_deref(),
            &self.installed_models(),
        );
        processing.graphs.push(graph);
        self.write(&processing);
        crate::graph_editor_ui::open(self, &id);
    }

    /// Add the ready-made setup `preset` of `kind` and open it: back as
    /// shipped when it was deleted, a copy when it is still there.
    pub(crate) fn add_ready_made(self: &Rc<Self>, kind: Kind, preset: &str) {
        let Some(shipped) = myna_graphs::graphs::ready_made(kind)
            .into_iter()
            .find(|g| g.id == preset)
        else {
            return;
        };
        let shipped = myna_control::setup_start::fit(shipped, &self.installed_models());
        // TRANSLATORS: the name of a copy of a setup; {setup} is its name.
        let copy = gettextrs::gettext("{setup} copy")
            .replace("{setup}", &myna_control::graphs_view::name(&shipped));
        let mut processing = self.processing();
        let id = myna_control::setup_start::add_ready_made(
            &mut processing,
            shipped,
            &glib::uuid_string_random(),
            &copy,
        );
        self.write(&processing);
        crate::graph_editor_ui::open(self, &id);
    }

    #[expect(
        clippy::too_many_lines,
        reason = "pre-existing long function; tracked for burn-down in split-config-monoliths-and-tighten-layering"
    )]
    pub(crate) fn refresh(self: &Rc<Self>) {
        let tabs = self.tabs.borrow().clone();
        for tab in tabs {
            tab.refresh(self);
        }
        let focused = self.focused_name();
        let mut old_rows = std::mem::take(&mut *self.rows.borrow_mut());
        let old_keys = std::mem::take(&mut *self.row_keys.borrow_mut());
        let mut kept: Vec<adw::ActionRow> = Vec::new();
        let mut row_keys: Vec<String> = Vec::new();
        let mut intact = true;
        let notice = self.newer_setups_notice();
        if let Some(add) = self.group.header_suffix() {
            add.set_visible(notice.is_none());
        }
        self.group.set_description(Some(
            &notice.unwrap_or_else(|| gettextrs::gettext("Choose how Myna treats your words.")),
        ));
        let processing = self.processing();
        let (world, dictated) = (self.world(), self.dictated());
        let active = processing.active().map(|graph| graph.id.clone());
        let mut rows = Vec::new();
        for graph in processing
            .graphs
            .iter()
            .filter(|c| c.kind == Kind::Dictation && !myna_control::graphs_view::cannot_run_yet(c))
        {
            let lines = step_view::lines(graph, &dictated, &world);
            let spoken = myna_control::graph_edit::spoken_steps(graph, &dictated, &world);
            let spoken_install = spoken.iter().find_map(|step| step.install.clone());
            let what = match myna_control::graphs_view::blurb(graph) {
                Some(blurb) if step_view::runs_once_installed(&lines) => blurb,
                _ => summary(graph, &lines, &world, &dictated),
            };
            let own_keys =
                myna_control::graphs_view::own_keys(graph).map(crate::shortcut_ui::key_label);
            let line =
                myna_control::graphs_view::subtitle(&what, own_keys.as_deref(), graph.modified());
            let large = gtk::Settings::default()
                .is_some_and(|s| myna_control::graphs_view::large_text(s.gtk_xft_dpi()));
            let shown = myna_control::graph_edit::steps(graph, &dictated, &world, |_| false);
            let waiting = shown
                .iter()
                .find(|step| step.targets.is_none() && step.install.is_some())
                .filter(|_| spoken_install.is_none())
                .cloned();
            let target = shown
                .into_iter()
                .enumerate()
                .find_map(|(index, step)| Some((index, step.targets.clone()?, step)));
            let key = format!(
                "{graph:?}|{lines:?}|{what}|{line}|{spoken_install:?}|{:?}|{:?}|{active:?}|{large}|{:?}|{:?}|{:?}",
                target.as_ref().map(|(i, t, s)| (i, t, &s.install)),
                waiting.as_ref().map(|s| &s.install),
                self.busy.borrow(),
                self.queued
                    .borrow()
                    .iter()
                    .map(|(snap, _)| snap.clone())
                    .collect::<Vec<_>>(),
                self.clicked.borrow(),
            );
            let at = kept.len();
            let same = old_rows.get(at).filter(|r| {
                intact && old_keys.get(at) == Some(&key) && r.widget_name() == graph.id
            });
            if let Some(row) = same {
                kept.push(row.clone());
                row_keys.push(key);
                continue;
            }
            if intact {
                intact = false;
                for row in old_rows.drain(at..) {
                    self.group.remove(&row);
                }
            }
            row_keys.push(key);
            let row = self.row(&myna_control::graphs_view::name(graph), &line, &graph.id);
            row.1
                .set_active(active.as_deref() == Some(graph.id.as_str()));
            // Beside the name while the row is wide, under it when large
            // text or a narrow window would squeeze the name to a letter a
            // line.
            let host = adw::ActionRow::new();
            if let Some((index, targets, step)) = target {
                self.add_target(&host, graph, index, targets);
                // A language picked that is not installed yet: offer it here,
                // not only in the editor.
                if let Some(install) = step.install {
                    crate::step_list_view::install_button(
                        self,
                        &host,
                        &step.title,
                        Some(&myna_control::graphs_view::name(graph)),
                        install,
                    );
                }
            }
            if let Some((title, install)) = waiting.and_then(|s| Some((s.title, s.install?))) {
                crate::step_list_view::install_button(
                    self,
                    &host,
                    &title,
                    Some(&myna_control::graphs_view::name(graph)),
                    install,
                );
            }
            if let Some(install) = spoken_install {
                let title = spoken.first().map(|s| s.title.clone()).unwrap_or_default();
                crate::step_list_view::install_button(
                    self,
                    &host,
                    &title,
                    Some(&myna_control::graphs_view::name(graph)),
                    install,
                );
            }
            // A pill beside the name at normal size; under the subtitle
            // when large text would squeeze the row.
            let mut pills = Vec::new();
            if let Some(caveat) = myna_control::graphs_view::caveat(graph) {
                pills.push(caveat);
            }
            if large && !pills.is_empty() {
                row.0
                    .set_subtitle(&format!("{line}\n{}", pills.join(" · ")));
            } else {
                for pill in &pills {
                    row.0.add_suffix(&caveat_pill(pill));
                }
            }
            wrap_suffixes(&host, &row.0);
            row.0.add_suffix(&crate::ui::chevron());
            // Focus lands on the row, not its radio, so the row says which
            // setup is on: a screen reader hears no checked state otherwise.
            let on = active.as_deref() == Some(graph.id.as_str());
            let mut said = Vec::new();
            if on {
                said.push(gettextrs::gettext("In use."));
            }
            said.push(what.clone());
            if let Some(keys) = &own_keys {
                said.push(keys.clone());
            }
            if graph.modified() {
                // TRANSLATORS: appended to a setup's description for screen readers.
                said.push(gettextrs::gettext("Modified from the ready-made setup."));
            }
            let said = said.join(" ");
            describe(row.0.upcast_ref(), &said);
            describe(row.1.upcast_ref(), &said);
            if on {
                // Orca reads a row by its name and labels, not its
                // description: the state has to be in the name.
                // TRANSLATORS: a setup's name for screen readers when it is the one on.
                let frame = gettextrs::gettext("{setup}, in use");
                let named = frame.replace("{setup}", &myna_control::graphs_view::name(graph));
                row.0.reset_relation(gtk::AccessibleRelation::LabelledBy);
                row.0
                    .update_property(&[gtk::accessible::Property::Label(&named)]);
            }
            rows.push(row);
        }
        for (row, check) in &rows {
            check.connect_toggled({
                let ui = Rc::downgrade(self);
                let id = row.widget_name().to_string();
                move |check| {
                    let Some(ui) = ui.upgrade().filter(|_| check.is_active()) else {
                        return;
                    };
                    if ui.processing().active.as_deref() == Some(id.as_str()) {
                        return;
                    }
                    if let Err(e) = myna_settings::graphs::activate_in(&ui.settings, Some(&id)) {
                        glib::g_warning!(crate::LOG_DOMAIN, "setup not picked: {e}");
                        return;
                    }
                    if let Some(graph) = ui.processing().graph(&id) {
                        // TRANSLATORS: said by the screen reader when a setup is picked.
                        let frame = gettextrs::gettext("{setup} in use");
                        let said =
                            frame.replace("{setup}", &myna_control::graphs_view::name(graph));
                        check.announce(&said, gtk::AccessibleAnnouncementPriority::Medium);
                        if myna_control::graphs_view::caveat(graph).is_some() {
                            // TRANSLATORS: a toast; {setup} is a setup's name.
                            let frame = gettextrs::gettext(
                                "{setup} is experimental and works on English only",
                            );
                            let toast = adw::Toast::new(
                                &frame.replace("{setup}", &myna_control::graphs_view::name(graph)),
                            );
                            ui.overlay.add_toast(toast);
                        }
                    }
                }
            });
        }
        if intact {
            for row in old_rows.drain(kept.len()..) {
                self.group.remove(&row);
            }
        }
        kept.extend(rows.into_iter().map(|(row, _)| row));
        *self.rows.borrow_mut() = kept;
        *self.row_keys.borrow_mut() = row_keys;
        if let Some(name) = focused {
            self.refocus(&name);
        }
        crate::graph_editor_ui::refresh(self);
        crate::plugins_ui::refresh(self);
    }

    /// The language a setup writes, picked in place: using the setup, so
    /// not a change that marks it Modified.
    fn add_target(
        self: &Rc<Self>,
        row: &adw::ActionRow,
        graph: &Graph,
        index: usize,
        targets: myna_control::graph_edit::Targets,
    ) {
        let names = targets.names();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let dropdown = gtk::DropDown::from_strings(&names);
        dropdown.set_selected(u32::try_from(targets.selected).unwrap_or(0));
        dropdown.set_valign(gtk::Align::Center);
        dropdown.set_enable_search(true);
        dropdown.set_expression(Some(gtk::PropertyExpression::new(
            gtk::StringObject::static_type(),
            None::<gtk::Expression>,
            "string",
        )));
        dropdown.set_widget_name(&format!("target-{}", graph.id));
        // TRANSLATORS: names the language picker of a setup such as "Write it in another language".
        let frame = gettextrs::gettext("Language for {setup}");
        // Its name would otherwise be the language it shows.
        dropdown.reset_relation(gtk::AccessibleRelation::LabelledBy);
        dropdown.update_property(&[gtk::accessible::Property::Label(
            &frame.replace("{setup}", &myna_control::graphs_view::name(graph)),
        )]);
        dropdown.connect_selected_notify({
            let (ui, id) = (Rc::downgrade(self), graph.id.clone());
            move |dropdown| {
                let Some(ui) = ui.upgrade() else { return };
                let Some(to) = usize::try_from(dropdown.selected())
                    .ok()
                    .and_then(|i| targets.tags.get(i))
                    .cloned()
                else {
                    return;
                };
                let mut processing = ui.processing();
                let change = myna_control::graph_edit::Edit::Target { step: index, to };
                if myna_control::graph_edit::apply(&mut processing, &id, change) {
                    ui.write(&processing);
                }
            }
        });
        row.add_suffix(&dropdown);
    }

    /// Delete setup `id`, with a toast whose Undo puts every setup back as
    /// it was, the one in use included.
    pub(crate) fn delete(self: &Rc<Self>, id: &str) {
        let before = self.processing();
        let Some(name) = before.graph(id).map(myna_control::graphs_view::name) else {
            return;
        };
        let mut after = before.clone();
        if !myna_control::graph_edit::apply(&mut after, id, myna_control::graph_edit::Edit::Delete)
        {
            return;
        }
        self.write(&after);
        // TRANSLATORS: a toast after deleting a setup; {setup} is its name.
        let frame = gettextrs::gettext("Deleted {setup}");
        let toast = crate::ui::undo_toast(&frame.replace("{setup}", &name));
        toast.connect_button_clicked({
            let ui = Rc::downgrade(self);
            move |_| {
                if let Some(ui) = ui.upgrade() {
                    ui.write(&before);
                }
            }
        });
        self.overlay.add_toast(toast);
    }

    fn focused_name(&self) -> Option<String> {
        let root = self.group.root()?;
        let window = root.downcast_ref::<gtk::Window>()?;
        explicit_name(&GtkWindowExt::focus(window)?)
    }

    /// Give focus back to the control named `name` after a rebuild, or to
    /// its row once the control is gone.
    fn refocus(&self, name: &str) {
        if let Some(widget) = crate::graph_editor_ui::find_named(self.group.upcast_ref(), name) {
            widget.grab_focus();
            return;
        }
        if let Some(row) = self.rows.borrow().iter().find(|r| r.widget_name() == name) {
            row.grab_focus();
        }
    }

    /// A row named by its graph's id: its radio picks the setup, the row
    /// itself opens it.
    fn row(
        self: &Rc<Self>,
        title: &str,
        subtitle: &str,
        id: &str,
    ) -> (adw::ActionRow, gtk::CheckButton) {
        let check = gtk::CheckButton::builder()
            .valign(gtk::Align::Center)
            .group(&self.radios)
            .build();
        // TRANSLATORS: names a setup's radio button; {setup} is its name.
        let frame = gettextrs::gettext("Use {setup}");
        check.update_property(&[gtk::accessible::Property::Label(
            &frame.replace("{setup}", title),
        )]);
        let row = adw::ActionRow::builder()
            .title(title)
            .subtitle(subtitle)
            .use_markup(false)
            .activatable(true)
            .name(id)
            .build();
        row.connect_activated({
            let (ui, id) = (Rc::downgrade(self), id.to_owned());
            move |_| {
                if let Some(ui) = ui.upgrade() {
                    crate::graph_editor_ui::open(&ui, &id);
                }
            }
        });
        row.add_prefix(&check);
        self.group.add(&row);
        (row, check)
    }
}

/// A small dimmed pill saying what a setup's user should know first.
fn descendants(w: &gtk::Widget, out: &mut Vec<gtk::Widget>) {
    let mut child = w.first_child();
    while let Some(x) = child {
        out.push(x.clone());
        descendants(&x, out);
        child = x.next_sibling();
    }
}

/// Move the controls added to `from` into `to` as one line, vertically
/// centred like the other rows' controls; the row puts the line under its
/// text when it is narrow.
fn wrap_suffixes(from: &adw::ActionRow, to: &adw::ActionRow) {
    let mut all = Vec::new();
    descendants(from.upcast_ref(), &mut all);
    let control = all.iter().find(|w| w.is::<gtk::DropDown>()).or_else(|| {
        all.iter()
            .find(|w| w.is::<gtk::Button>() && w.parent().is_some_and(|p| p.is::<gtk::Box>()))
    });
    let Some(suffixes) = control.and_then(WidgetExt::parent) else {
        return;
    };
    let mut controls = Vec::new();
    let mut child = suffixes.first_child();
    while let Some(x) = child {
        child = x.next_sibling();
        controls.push(x);
    }
    for control in &controls {
        control.unparent();
    }
    crate::ui::narrow::place_controls(to, controls);
}

pub(crate) fn caveat_pill(text: &str) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .wrap(false)
        .valign(gtk::Align::BaselineCenter)
        .css_classes(["caveat-pill"])
        .build()
}

/// A page pushed over the tab. The window's header holds the tab switcher,
/// so this one holds only the way back.
pub fn subpage(title: &str, content: &impl IsA<gtk::Widget>) -> adw::NavigationPage {
    let header = adw::HeaderBar::builder()
        .show_start_title_buttons(false)
        .show_end_title_buttons(false)
        .build();
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&header);
    toolbar.set_content(Some(content));
    adw::NavigationPage::builder()
        .title(title)
        .child(&toolbar)
        .build()
}

/// A graph's steps in a line, and what stops it running, if anything.
pub(crate) fn summary(
    graph: &Graph,
    lines: &[step_view::Line],
    world: &World,
    dictated: &Tongue,
) -> String {
    let on = graph.steps.iter().zip(lines).filter(|(step, _)| step.on);
    if step_view::idle(on.map(|(_, line)| &line.state)) {
        return myna_control::graphs_view::idle_note(&step_view::tongue_name(
            &dictated.to_string(),
        ));
    }
    let steps: Vec<String> = graph
        .steps
        .iter()
        .filter(|step| step.on)
        .map(|step| match step.params.get("to") {
            Some(to) => format!(
                "{} · {}",
                world.label(&step.task),
                step_view::tongue_name(to)
            ),
            None => world.label(&step.task),
        })
        .collect();
    let what = if steps.is_empty() {
        gettextrs::gettext("No steps")
    } else {
        steps.join(" → ")
    };
    if step_view::runs_once_installed(lines) {
        // Waiting for a download says so in the row's Install button.
        what
    } else {
        // TRANSLATORS: a graph's steps, then why some do not run.
        let frame = gettextrs::gettext("{steps} (some steps cannot run)");
        frame.replace("{steps}", &what)
    }
}

/// Open `url` in the web browser, on the user's own action; a toast on the
/// window says when none opens.
pub fn open_web(from: &gtk::Widget, url: &str) {
    let window = from.root().and_downcast::<gtk::Window>();
    let toast = from.ancestor(adw::ToastOverlay::static_type());
    gtk::UriLauncher::new(url).launch(window.as_ref(), gio::Cancellable::NONE, move |result| {
        if result.is_err()
            && let Some(overlay) = toast.and_downcast::<adw::ToastOverlay>()
        {
            overlay.add_toast(crate::ui::error_toast(&gettextrs::gettext(
                "Could not open the web browser",
            )));
        }
    });
}

/// Name a labelled button for assistive technology: it otherwise takes its
/// label's name, which its row's other buttons may share.
pub fn name_button(button: &gtk::Button, name: &str) {
    button.reset_relation(gtk::AccessibleRelation::LabelledBy);
    button.update_property(&[gtk::accessible::Property::Label(name)]);
}

/// Give `widget` this accessible description, in place of the one a
/// described-by relation would give: libadwaita sets that relation, which
/// wins over the property and reads as empty through GTK 4.14's AT-SPI.
pub fn describe(widget: &gtk::Accessible, description: &str) {
    widget.reset_relation(gtk::AccessibleRelation::DescribedBy);
    widget.update_property(&[gtk::accessible::Property::Description(description)]);
}

/// The name the code gave `widget`, none for GTK's default (its type name,
/// which every entry's inner text shares: refocusing "`GtkText`" after a
/// rebuild finds the first one, in a hidden popover, and takes the focus
/// from whatever was being typed in).
fn explicit_name(widget: &gtk::Widget) -> Option<String> {
    let name = widget.widget_name();
    (!name.is_empty() && name != widget.type_().name()).then(|| name.to_string())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// One download serves two steps of a snap: the one pressed shows it,
    /// the other says it is included, and an install nobody here pressed
    /// shows on both.
    #[test]
    fn only_the_pressed_step_shows_the_download_its_snap_serves() {
        crate::ui::on_gtk_thread(|| {
            let (ui, _page) = installed(&Graphs::shipped());
            let words = |widget: Option<gtk::Widget>| {
                widget.and_then(|w| {
                    w.downcast::<gtk::Label>()
                        .ok()
                        .map(|l| l.text().to_string())
                })
            };
            assert!(ui.step_status("myna-text", "Tidy up").is_none(), "idle");
            ui.begin("myna-text", &Action::Install(Vec::new()));
            assert!(
                ui.step_status("myna-text", "Tidy up")
                    .is_some_and(|w| w.is::<gtk::Box>()),
                "started elsewhere: the meter on every row"
            );
            ui.clicked
                .borrow_mut()
                .push(("myna-text".into(), "Tidy up".into()));
            assert!(
                ui.step_status("myna-text", "Tidy up")
                    .is_some_and(|w| w.is::<gtk::Box>()),
                "the pressed row has the meter"
            );
            assert_eq!(
                words(ui.step_status("myna-text", "Translate")).as_deref(),
                Some("Included in the download")
            );
            assert!(
                ui.step_status("myna-translation", "Translate").is_none(),
                "another snap's rows are not touched"
            );
            drop(ui.finished());
            assert!(ui.step_status("myna-text", "Tidy up").is_none());
            assert!(ui.clicked.borrow().is_empty());
        });
    }

    /// A discovery that ends while a press is in flight must not swap the
    /// row under the pointer: a row built from what it was built from stays
    /// the same widget, and a change builds again only from the changed row.
    #[test]
    fn a_refresh_keeps_the_rows_a_press_began_on() {
        crate::ui::on_gtk_thread(|| {
            let (ui, _page) = installed(&Graphs::shipped());
            let before = ui.rows.borrow().clone();
            assert!(before.len() > 1, "the shipped setups are listed");
            ui.refresh();
            assert_eq!(
                before,
                *ui.rows.borrow(),
                "nothing changed: the same widgets"
            );
            let mut graphs = ui.processing();
            let last = graphs.graphs.last_mut().unwrap();
            last.name = "Changed".into();
            ui.write(&graphs);
            ui.refresh();
            let after = ui.rows.borrow().clone();
            assert_eq!(before.len(), after.len());
            let n = before.len() - 1;
            assert_eq!(before[..n], after[..n], "the rows before the change stay");
            assert_ne!(before[n], after[n], "the changed row is built again");
        });
    }

    #[test]
    fn a_widget_nobody_named_is_not_a_name_to_refocus() {
        crate::ui::on_gtk_thread(|| {
            let text = gtk::Text::new();
            assert_eq!(explicit_name(text.upcast_ref()), None);
            text.set_widget_name("graph-name");
            assert_eq!(explicit_name(text.upcast_ref()), Some("graph-name".into()));
        });
    }

    /// A setup with no steps says "No steps" on the Transcribe page, not the
    /// name of a setup.
    #[test]
    fn an_empty_step_list_reads_as_no_steps() {
        let words = myna_graphs::graphs::presets().remove(0);
        let line = summary(&words, &[], &World::default(), &Tongue::parse("en"));
        assert_eq!(line, "No steps");
    }

    use myna_graphs::graphs::{Graph, Graphs, Kind, Trigger};

    /// The shipped schema over a memory store, holding `graphs`.
    pub(crate) fn store(graphs: &Graphs) -> gio::Settings {
        let settings = store_over(&gio::functions::memory_settings_backend_new());
        myna_settings::graphs::write(graphs, &settings).unwrap();
        settings
    }

    /// The shipped schema over `backend`.
    pub(crate) fn store_over(backend: &gio::SettingsBackend) -> gio::Settings {
        let schema = schema_source()
            .lookup(myna_settings::settings::SCHEMA_ID, true)
            .unwrap();
        gio::Settings::new_full(&schema, Some(backend), None)
    }

    /// The shipped schemas, compiled.
    pub(crate) fn schema_source() -> gio::SettingsSchemaSource {
        let dir = std::env::temp_dir().join(format!("myna-ui-schema-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let source =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../data/glib-2.0/schemas");
        for entry in std::fs::read_dir(source).unwrap().flatten() {
            if entry.path().extension().is_some_and(|e| e == "xml") {
                std::fs::copy(entry.path(), dir.join(entry.file_name())).unwrap();
            }
        }
        assert!(
            std::process::Command::new("glib-compile-schemas")
                .arg(&dir)
                .status()
                .unwrap()
                .success()
        );
        gio::SettingsSchemaSource::from_directory(&dir, None, false).unwrap()
    }

    /// Run the main loop for `ms`, long enough for idle work and the
    /// keyfile store's file monitor.
    pub(crate) fn pump(ms: u64) {
        let end = std::time::Instant::now() + std::time::Duration::from_millis(ms);
        while std::time::Instant::now() < end {
            glib::MainContext::default().iteration(false);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }

    /// Run the main loop until `done` holds or `ms` pass; whether it held.
    /// For what the compositor or an idle callback settles in its own time.
    pub(crate) fn pump_until(ms: u64, mut done: impl FnMut() -> bool) -> bool {
        let end = std::time::Instant::now() + std::time::Duration::from_millis(ms);
        loop {
            glib::MainContext::default().iteration(false);
            if done() {
                return true;
            }
            if std::time::Instant::now() >= end {
                return false;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }

    /// Type `text` a key at a time into whatever holds `window`'s focus,
    /// as a person would: a key goes nowhere once focus has left its field.
    pub(crate) fn type_keys(window: &gtk::Window, text: &str) {
        for key in text.chars() {
            if let Some(field) = GtkWindowExt::focus(window).and_downcast::<gtk::Text>() {
                // As a key does: it replaces what is selected.
                field.delete_selection();
                field.emit_by_name::<()>("insert-at-cursor", &[&key.to_string()]);
            }
            pump(100);
        }
    }

    /// The setups list over `graphs`.
    pub(crate) fn installed(graphs: &Graphs) -> (Rc<ProcessingUi>, adw::PreferencesPage) {
        let page = adw::PreferencesPage::new();
        let ui = ProcessingUi::install(
            &adw::NavigationView::new(),
            &page,
            &adw::ToastOverlay::new(),
            store(graphs),
        );
        (ui, page)
    }

    /// How many "Waiting for the other change" notes `root` shows.
    pub(crate) fn waiting_notes(root: &gtk::Widget) -> usize {
        let mut inside = Vec::new();
        all(root, &mut inside);
        inside
            .iter()
            .filter_map(|w| w.downcast_ref::<gtk::Label>())
            .filter(|l| l.label() == "Waiting for the other change")
            .count()
    }

    pub(crate) fn all(root: &gtk::Widget, out: &mut Vec<gtk::Widget>) {
        let mut child = root.first_child();
        while let Some(widget) = child {
            out.push(widget.clone());
            all(&widget, out);
            child = widget.next_sibling();
        }
    }

    /// A narrow window, in pixels.
    pub(crate) const NARROW: i32 = 360;

    /// A narrow window under text at 200%, restored when dropped. Text
    /// only grows in widgets a window holds, and only for a change made
    /// after the window is up, so the window comes first and the pages
    /// are built, and shown, after it.
    pub(crate) struct NarrowWindow {
        window: gtk::Window,
        dpi: i32,
    }

    impl NarrowWindow {
        pub(crate) fn large_text() -> Self {
            let window = gtk::Window::builder()
                .default_width(NARROW)
                .default_height(if shots_dir().is_some() { 1400 } else { -1 })
                .build();
            crate::ui::narrow::install(&window);
            window.present();
            settle();
            let settings = gtk::Settings::default().unwrap();
            let dpi = settings.gtk_xft_dpi();
            settings.set_gtk_xft_dpi(192 * 1024);
            settle();
            Self { window, dpi }
        }

        /// The narrowest window `measured` fits while `placed`, which holds
        /// it or is it, is shown in this one, and what is wider than that.
        pub(crate) fn needs(
            &self,
            placed: &impl IsA<gtk::Widget>,
            measured: &gtk::Widget,
        ) -> (i32, Vec<String>) {
            self.window.set_child(Some(placed));
            settle_layout(&self.window);
            let seen = (min_width(measured), too_wide(measured, NARROW));
            self.window.set_child(gtk::Widget::NONE);
            seen
        }
    }

    impl NarrowWindow {
        /// A picture of `placed`, scrolled down `by` pixels, when
        /// `MYNA_NARROW_SHOTS` asks for pictures.
        pub(crate) fn shoot_scrolled(&self, name: &str, placed: &impl IsA<gtk::Widget>, by: f64) {
            self.window.set_child(Some(placed));
            settle_layout(&self.window);
            let mut inside = Vec::new();
            all(placed.upcast_ref(), &mut inside);
            for scrolled in inside
                .iter()
                .filter_map(|w| w.downcast_ref::<gtk::ScrolledWindow>())
            {
                scrolled.vadjustment().set_value(by);
            }
            settle_layout(&self.window);
            if let Some(dir) = shots_dir() {
                save_shot(&self.window, &dir.join(format!("{}.png", file_name(name))));
            }
            self.window.set_child(gtk::Widget::NONE);
        }
    }

    impl NarrowWindow {
        /// The controls on `placed` that have no name for a screen reader.
        pub(crate) fn unnamed(
            &self,
            name: &str,
            placed: &impl IsA<gtk::Widget>,
            measured: &gtk::Widget,
        ) -> Vec<String> {
            self.window.set_child(Some(placed));
            settle_layout(&self.window);
            let found = crate::ui::narrow::audit::unnamed_controls(measured)
                .into_iter()
                .chain(crate::ui::narrow::audit::collapsed_controls(measured))
                .chain(crate::ui::narrow::audit::overlapping_siblings(measured))
                .chain(crate::ui::narrow::audit::short_widgets(measured))
                .map(|what| format!("{name}: {what}"))
                .collect();
            self.window.set_child(gtk::Widget::NONE);
            found
        }

        /// What is wrong with `placed` in this window: wider than the
        /// window, or a word broken or cut off.
        pub(crate) fn problems(
            &self,
            name: &str,
            placed: &impl IsA<gtk::Widget>,
            measured: &gtk::Widget,
        ) -> Vec<String> {
            self.window.set_child(Some(placed));
            settle_layout(&self.window);
            let mut found = Vec::new();
            let min = min_width(measured);
            if min > NARROW {
                found.push(format!(
                    "{name} needs {min} px: {:#?}",
                    too_wide(measured, NARROW)
                ));
            }
            if self.window.width() > NARROW {
                found.push(format!(
                    "{name} makes the window {} px",
                    self.window.width()
                ));
            }
            if let Some(dir) = shots_dir() {
                save_shot(&self.window, &dir.join(format!("{}.png", file_name(name))));
            }
            found.extend(
                crate::ui::narrow::audit::broken_words(measured)
                    .into_iter()
                    .map(|what| format!("{name} {what}")),
            );
            self.window.set_child(gtk::Widget::NONE);
            found
        }
    }

    /// Where `MYNA_NARROW_SHOTS` asks for a picture of each page.
    pub(crate) fn shots_dir() -> Option<std::path::PathBuf> {
        std::env::var_os("MYNA_NARROW_SHOTS").map(std::path::PathBuf::from)
    }

    pub(crate) fn file_name(name: &str) -> String {
        name.chars()
            .map(|c| {
                if c.is_alphanumeric() {
                    c.to_ascii_lowercase()
                } else {
                    '-'
                }
            })
            .collect()
    }

    /// A picture of `window` as it is drawn.
    pub(crate) fn save_shot(window: &impl IsA<gtk::Widget>, path: &std::path::Path) {
        let (width, height) = (f64::from(window.width()), f64::from(window.height()));
        let paintable = gtk::WidgetPaintable::new(Some(window));
        let snapshot = gtk::Snapshot::new();
        paintable.snapshot(&snapshot, width, height);
        let renderer = window.native().and_then(|native| native.renderer());
        if let (Some(node), Some(renderer)) = (snapshot.to_node(), renderer) {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            renderer
                .render_texture(node, None)
                .save_to_png(path)
                .unwrap();
        }
    }

    impl Drop for NarrowWindow {
        fn drop(&mut self) {
            gtk::Settings::default().unwrap().set_gtk_xft_dpi(self.dpi);
            self.window.destroy();
        }
    }

    /// Run the main loop until `widget`'s window has laid out and then gone
    /// quiet for 150 ms and has given every shown label a width: the sweep
    /// of its labels takes a layout or two, and a loaded machine paints
    /// late.
    pub(crate) fn settle_layout(widget: &impl IsA<gtk::Widget>) {
        let Some(clock) = widget.frame_clock() else {
            pump(150);
            return;
        };
        // The quiet counts from when a layout is done, not from when it
        // starts: on a loaded machine a layout and its paint take longer
        // than the quiet, and what the layout queued has not run yet. A
        // window that is already laid out never lays out again: frames
        // that pass with no layout in them are the quiet then.
        let last = Rc::new(Cell::new(None));
        let laid_out = Rc::new(Cell::new(false));
        let frames = Rc::new(Cell::new(0_u32));
        let id = clock.connect_layout({
            let laid_out = Rc::clone(&laid_out);
            move |_| laid_out.set(true)
        });
        let painted = clock.connect_paint({
            let last = Rc::clone(&last);
            move |_| {
                if laid_out.replace(false) {
                    last.set(Some(std::time::Instant::now()));
                }
            }
        });
        let counted = clock.connect_update({
            let frames = Rc::clone(&frames);
            move |_| frames.set(frames.get() + 1)
        });
        let start = std::time::Instant::now();
        let quiet = std::time::Duration::from_millis(150);
        while start.elapsed() < std::time::Duration::from_secs(5)
            && (last.get().map_or_else(
                || frames.get() < 3 || start.elapsed() < quiet,
                |at| at.elapsed() < quiet,
            ) || unallocated(widget))
        {
            pump(10);
        }
        clock.disconnect(counted);
        clock.disconnect(id);
        clock.disconnect(painted);
    }

    /// Whether a label with text is shown under `widget` and has not been
    /// given a width: a page added to the window is laid out in a frame
    /// that, on a loaded machine, can come later than the quiet that ends
    /// the wait, and a label read before it is laid out looks broken.
    fn unallocated(widget: &impl IsA<gtk::Widget>) -> bool {
        let mut all_widgets = Vec::new();
        all(widget.upcast_ref(), &mut all_widgets);
        all_widgets.iter().any(|w| {
            w.is_mapped()
                && w.width() == 0
                && w.downcast_ref::<gtk::Label>()
                    .is_some_and(|label| !label.text().is_empty())
        })
    }

    pub(crate) fn settle() {
        while glib::MainContext::default().iteration(false) {}
    }

    /// The minimum width of `widget`: the narrowest window it fits.
    pub(crate) fn min_width(widget: &impl IsA<gtk::Widget>) -> i32 {
        widget.measure(gtk::Orientation::Horizontal, -1).0
    }

    /// The widgets under `root` whose own minimum width is over `limit`.
    pub(crate) fn too_wide(root: &gtk::Widget, limit: i32) -> Vec<String> {
        let mut widgets = Vec::new();
        all(root, &mut widgets);
        widgets
            .iter()
            .filter(|w| min_width(*w) > limit)
            .map(|w| {
                let title = w
                    .downcast_ref::<adw::PreferencesRow>()
                    .map(|row| format!(" {:?}", row.title()))
                    .unwrap_or_default();
                let mut parts = Vec::new();
                let mut child = w.first_child();
                while let Some(part) = child {
                    if part.is_visible() {
                        let mut inside = Vec::new();
                        all(&part, &mut inside);
                        let words: Vec<String> = inside
                            .iter()
                            .filter_map(|w| w.downcast_ref::<gtk::Label>())
                            .filter(|_| min_width(&part) > 150)
                            .map(|l| {
                                format!(
                                    "{:?} wrap={} {:?} ellipsize={:?}",
                                    l.text().chars().take(30).collect::<String>(),
                                    l.wraps(),
                                    l.wrap_mode(),
                                    l.ellipsize()
                                )
                            })
                            .collect();
                        parts.push(format!(
                            "{} {} {}",
                            part.type_().name(),
                            min_width(&part),
                            words.join("; ")
                        ));
                    }
                    child = part.next_sibling();
                }
                let parts = if parts.len() > 1 {
                    format!(" = {}", parts.join(" + "))
                } else {
                    String::new()
                };
                format!(
                    "{} {:?}{title} {}{parts}",
                    w.type_().name(),
                    w.css_name(),
                    min_width(w)
                )
            })
            .collect()
    }

    fn shipped_with(change: impl FnOnce(&mut Graphs)) -> Graphs {
        let mut graphs = Graphs::shipped();
        change(&mut graphs);
        graphs
    }

    fn row_of(page: &adw::PreferencesPage, id: &str) -> adw::ActionRow {
        let mut widgets = Vec::new();
        all(page.upcast_ref(), &mut widgets);
        widgets
            .into_iter()
            .find(|w| w.widget_name() == id && w.is::<adw::ActionRow>())
            .and_downcast()
            .expect("the setup's row")
    }

    fn labels(row: &adw::ActionRow) -> Vec<String> {
        let mut widgets = Vec::new();
        all(row.upcast_ref(), &mut widgets);
        widgets
            .into_iter()
            .filter_map(|w| w.downcast::<gtk::Label>().ok())
            .map(|l| l.label().to_string())
            .collect()
    }

    fn radio_of(row: &adw::ActionRow) -> gtk::CheckButton {
        let mut widgets = Vec::new();
        all(row.upcast_ref(), &mut widgets);
        widgets
            .into_iter()
            .find_map(|w| w.downcast::<gtk::CheckButton>().ok())
            .expect("a radio")
    }

    fn translate_with_keys() -> Graphs {
        shipped_with(|graphs| {
            let graph = graphs.graph_mut("another-language").unwrap();
            graph.trigger = Some(Trigger::Shortcut {
                keys: Some("<Super>k".into()),
            });
            graph.steps[0].params.insert("to".into(), "de".into());
        })
    }

    #[test]
    fn a_rows_language_and_install_share_one_centred_line_and_every_row_is_as_tall() {
        crate::ui::on_gtk_thread(|| {
            // A test before this one may have left the text scale unset, and
            // libadwaita sizes the page's clamp in scaled units.
            gtk::Settings::default().unwrap().set_gtk_xft_dpi(96 * 1024);
            crate::ui::register_resources();
            let (_ui, page) = installed(&Graphs::shipped());
            let window = gtk::Window::builder()
                .default_width(800)
                .default_height(900)
                .child(&page)
                .build();
            window.present();
            settle_layout(&window);
            // A row leaves its narrow layout on the first tick that sees its
            // width, which a loaded runner can run after the layout settles.
            let heights = || -> Vec<i32> {
                ["just-my-words", "clean-and-tidy", "another-language"]
                    .into_iter()
                    .map(|id| row_of(&page, id).height())
                    .collect()
            };
            pump_until(5000, || {
                let h = heights();
                h.iter().all(|x| (x - h[0]).abs() <= 8)
            });
            let row = row_of(&page, "another-language");
            let mut widgets = Vec::new();
            all(row.upcast_ref(), &mut widgets);
            let picker = widgets
                .iter()
                .find(|w| w.is::<gtk::DropDown>())
                .expect("the language picker");
            let install = widgets
                .iter()
                .find(|w| {
                    w.downcast_ref::<gtk::Button>()
                        .is_some_and(|b| b.label().as_deref() == Some("Install"))
                })
                .expect("an Install button");
            assert_eq!(picker.parent(), install.parent());
            assert!(picker.ancestor(gtk::FlowBox::static_type()).is_none());
            let at = |w: &gtk::Widget| w.compute_bounds(&row).unwrap();
            let (p, i) = (at(picker), at(install));
            assert!(
                (p.y() + p.height() / 2.0 - i.y() - i.height() / 2.0).abs() < 2.0,
                "one line: {p:?} {i:?}"
            );
            let heights = heights();
            window.destroy();
            assert!(
                heights.iter().all(|h| (h - heights[0]).abs() <= 8),
                "the rows' heights: {heights:?}"
            );
        });
    }

    /// Every setup waiting for a download offers it in its row, the same
    /// button beside the name: Clean and tidy, Translate and Interpreter.
    #[test]
    fn every_setup_waiting_for_a_download_has_an_install_button() {
        crate::ui::on_gtk_thread(|| {
            let (_ui, page) = installed(&Graphs::shipped());
            for id in ["clean-and-tidy", "another-language", "interpreter"] {
                let row = row_of(&page, id);
                assert!(
                    labels(&row).iter().any(|l| l == "Install"),
                    "{id} shows no Install button"
                );
            }
        });
    }

    /// One short plain line under each ready-made setup's name: no chain of
    /// steps, no arrows, no language frame, and no "needs a download", which
    /// the Install button already says.
    #[test]
    fn a_ready_made_setup_has_one_plain_line() {
        crate::ui::on_gtk_thread(|| {
            let (_ui, page) = installed(&Graphs::shipped());
            for id in [
                "just-my-words",
                "clean-and-tidy",
                "another-language",
                "interpreter",
            ] {
                let line = row_of(&page, id).subtitle().unwrap().to_string();
                for jargon in ["→", "needs a download", "Steps for", "Any language"] {
                    assert!(!line.contains(jargon), "{id}: {line}");
                }
                assert!(line.chars().count() < 70, "{id}: {line}");
            }
        });
    }

    /// Controls as wide as their words, a pill or none: the arrow ends
    /// every row, so the arrows make one column.
    /// At the width of a narrow window a row's controls wrap under its
    /// text and the row grows to hold them: none reaches below its row.
    #[test]
    fn at_480_px_the_controls_of_every_row_stay_inside_their_row() {
        crate::ui::on_gtk_thread(|| {
            crate::ui::register_resources();
            let (_ui, page) = installed(&Graphs::shipped());
            let window = gtk::Window::builder()
                .default_width(480)
                .default_height(900)
                .child(&page)
                .build();
            window.present();
            settle_layout(&window);
            if let Some(dir) = shots_dir() {
                save_shot(&window, &dir.join("setup-rows-480.png"));
            }
            let mut out = Vec::new();
            let mut widgets = Vec::new();
            all(page.upcast_ref(), &mut widgets);
            for row in widgets
                .iter()
                .filter_map(|w| w.downcast_ref::<adw::ActionRow>())
            {
                let mut inside = Vec::new();
                all(row.upcast_ref(), &mut inside);
                for button in inside
                    .iter()
                    .filter(|w| w.is::<gtk::Button>() && w.is_mapped())
                {
                    let at = button.compute_bounds(row).unwrap();
                    if f64::from(at.y() + at.height()) > f64::from(row.height()) + 1.0 {
                        out.push(format!("{}: {at:?} in {}", row.title(), row.height()));
                    }
                }
            }
            window.destroy();
            assert!(out.is_empty(), "{out:#?}");
        });
    }

    #[test]
    fn the_arrows_of_the_setup_rows_line_up() {
        crate::ui::on_gtk_thread(|| {
            crate::ui::register_resources();
            let (_ui, page) = installed(&Graphs::shipped());
            let window = gtk::Window::builder()
                .default_width(800)
                .default_height(900)
                .child(&page)
                .build();
            window.present();
            settle_layout(&window);
            if let Some(dir) = shots_dir() {
                save_shot(&window, &dir.join("setup-rows-wide.png"));
            }
            let mut widgets = Vec::new();
            all(page.upcast_ref(), &mut widgets);
            let rows: Vec<_> = widgets
                .iter()
                .filter_map(|w| w.downcast_ref::<adw::ActionRow>())
                .filter(|row| Graphs::shipped().graph(&row.widget_name()).is_some())
                .collect();
            assert!(rows.len() > 2, "the setups");
            let gaps: Vec<_> = rows
                .iter()
                .map(|row| {
                    let mut inside = Vec::new();
                    all((*row).upcast_ref(), &mut inside);
                    let arrow = inside
                        .iter()
                        .filter_map(|w| w.downcast_ref::<gtk::Image>())
                        .find(|i| i.icon_name().as_deref() == Some("myna-go-next-symbolic"))
                        .expect("the row's arrow");
                    let at = arrow.compute_bounds(*row).unwrap();
                    (
                        row.widget_name(),
                        f64::from(row.width()) - f64::from(at.x() + at.width()),
                    )
                })
                .collect();
            window.destroy();
            assert!(
                gaps.iter()
                    .all(|(_, gap)| (gap - gaps[0].1).abs() < 1.0 && *gap < 24.0),
                "pixels from each arrow to its row's end: {gaps:?}"
            );
        });
    }

    #[test]
    fn a_setup_with_keys_of_its_own_keeps_its_radio_and_a_quiet_row() {
        crate::ui::on_gtk_thread(|| {
            let (_ui, page) = installed(&translate_with_keys());
            let row = row_of(&page, "another-language");
            let radio = radio_of(&row);
            assert!(radio.is_visible() && radio.is_sensitive());
            assert!(row.is_activatable());
            let subtitle = row.subtitle().unwrap().to_string();
            assert!(subtitle.contains('K'), "keys in the subtitle: {subtitle}");
            assert!(subtitle.ends_with("Modified"), "{subtitle}");
            // No separate Modified label, keycaps, reset or delete buttons
            // beside the controls: resetting and deleting live in the editor.
            assert!(!labels(&row).iter().any(|l| l == "Modified"));
            let mut widgets = Vec::new();
            all(row.upcast_ref(), &mut widgets);
            assert!(
                !widgets
                    .iter()
                    .any(|w| w.widget_name() == "reset-another-language")
            );
            assert!(
                !widgets
                    .iter()
                    .any(|w| w.widget_name() == "delete-another-language")
            );
            assert!(!widgets.iter().any(|w| {
                w.downcast_ref::<gtk::Button>().is_some_and(|b| {
                    matches!(
                        b.icon_name().as_deref(),
                        Some("edit-undo-symbolic" | "user-trash-symbolic")
                    )
                })
            }));
        });
    }

    #[test]
    fn the_dictation_tab_has_add_setup_and_plugins_instead_of_advanced() {
        crate::ui::on_gtk_thread(|| {
            let (ui, page) = installed(&Graphs::shipped());
            let mut widgets = Vec::new();
            all(page.upcast_ref(), &mut widgets);
            let group = widgets
                .iter()
                .find_map(|w| {
                    w.downcast_ref::<adw::PreferencesGroup>()
                        .filter(|g| g.title() == "What Myna does to your words")
                })
                .expect("the setups group");
            let add = group.header_suffix().expect("Add Setup in header");
            assert!(add.is_visible());
            let rows: Vec<_> = widgets
                .iter()
                .filter_map(|w| w.downcast_ref::<adw::ActionRow>())
                .collect();
            assert!(!rows.iter().any(|r| r.title() == "Advanced"));
            let plugins = rows
                .iter()
                .find(|r| r.title() == "Plugins")
                .expect("the Plugins row");
            assert_eq!(
                plugins.subtitle().as_deref(),
                Some("What steps can be added, and the memory models use")
            );
            ActionRowExt::activate(*plugins);
            assert!(ui.managing.borrow().is_some(), "Plugins page opened");

            ui.settings
                .set_string(myna_graphs::graphs::KEY_GRAPHS, r#"{"version":99}"#)
                .unwrap();
            assert!(!add.is_visible());
            ui.settings.reset(myna_graphs::graphs::KEY_GRAPHS);
            assert!(add.is_visible());
        });
    }

    #[test]
    fn models_changed_refreshes_an_open_setup_editor() {
        struct Hub(Cell<&'static str>);
        impl ModelHub for Hub {
            fn choices(&self) -> Vec<ModelChoice> {
                vec![ModelChoice {
                    snap: self.0.get().into(),
                    name: self.0.get().into(),
                    connected: true,
                    in_use: true,
                    switching: false,
                    installing: None,
                    best: None,
                }]
            }
            fn switch_to(&self, _: &str) {}
            fn connect(&self, _: &str) {}
            fn speech_models(
                &self,
                _: crate::backend_ui::AskRemove,
            ) -> Option<crate::ui::SpeechModels> {
                None
            }
            fn hint(&self) -> Option<String> {
                None
            }
        }
        crate::ui::on_gtk_thread(|| {
            let (ui, _page) = installed(&Graphs::shipped());
            let hub = Rc::new(Hub(Cell::new("myna-parakeet")));
            let trait_hub: Rc<dyn ModelHub> = Rc::<Hub>::clone(&hub);
            ui.set_model_hub(Rc::downgrade(&trait_hub));
            crate::graph_editor_ui::open(&ui, "clean-and-tidy");
            let editor_labels = || {
                let page = ui.editor().expect("open editor").page.clone();
                let mut widgets = Vec::new();
                all(page.upcast_ref(), &mut widgets);
                widgets
                    .into_iter()
                    .filter_map(|w| w.downcast::<gtk::Label>().ok())
                    .map(|l| l.label().to_string())
                    .collect::<Vec<_>>()
            };
            assert!(editor_labels().contains(&"Parakeet".to_owned()));
            hub.0.set("myna-whisper");
            ui.models_changed();
            assert!(editor_labels().contains(&"Whisper".to_owned()));
        });
    }

    #[test]
    fn the_caveat_pill_is_one_short_line_and_moves_under_large_text() {
        crate::ui::on_gtk_thread(|| {
            let settings = gtk::Settings::default().unwrap();
            settings.set_gtk_xft_dpi(96 * 1024);
            let (_ui, page) = installed(&Graphs::shipped());
            let row = row_of(&page, "clean-and-tidy");
            let mut widgets = Vec::new();
            all(row.upcast_ref(), &mut widgets);
            let pill = widgets
                .iter()
                .filter_map(|w| w.downcast_ref::<gtk::Label>())
                .find(|l| l.label() == "Experimental")
                .expect("the pill beside the name");
            assert!(!pill.wraps(), "a pill never wraps");
            assert!(!row.subtitle().unwrap().contains("Experimental"));

            settings.set_gtk_xft_dpi(96 * 1024 * 2);
            while glib::MainContext::default().iteration(false) {}
            let row = row_of(&page, "clean-and-tidy");
            assert!(row.subtitle().unwrap().contains("Experimental"));
            assert!(!labels(&row).iter().any(|l| l == "Experimental"));
            settings.set_gtk_xft_dpi(96 * 1024);
        });
    }

    /// GTK 4.14 sized a box of a wrapping name and this pill 22 high at no
    /// width and 23 at a huge one, and warned "Expect overlapping widgets"
    /// each time the setups page opened; aligned on the name's baseline
    /// the two agree.
    #[test]
    fn the_name_and_its_caveat_pill_measure_the_same_at_any_width() {
        crate::ui::on_gtk_thread(|| {
            let (_ui, page) = installed(&Graphs::shipped());
            let mut widgets = Vec::new();
            all(page.upcast_ref(), &mut widgets);
            let pill = widgets
                .iter()
                .filter_map(|w| w.downcast_ref::<gtk::Label>())
                .find(|l| l.label() == "Experimental")
                .expect("the pill beside the name");
            let named = pill.parent().expect("the box of the name and the pill");
            let at = |width| named.measure(gtk::Orientation::Vertical, width).0;
            assert_eq!(at(-1), at(1 << 20));
        });
    }

    #[test]
    fn a_row_opens_its_setup_and_only_the_radio_picks_it() {
        crate::ui::on_gtk_thread(|| {
            let (ui, page) = installed(&Graphs::shipped());
            let before = ui.processing().active.clone();
            assert_ne!(before.as_deref(), Some("another-language"));
            let row = row_of(&page, "another-language");
            ActionRowExt::activate(&row);
            let opened = ui.editor().map(|e| e.id.clone());
            assert_eq!(opened.as_deref(), Some("another-language"));
            assert_eq!(ui.processing().active, before);
            let page = ui.editor().unwrap().page.clone();
            let mut inside = Vec::new();
            all(page.upcast_ref(), &mut inside);
            assert!(
                !inside
                    .iter()
                    .filter_map(|w| w.downcast_ref::<adw::PreferencesGroup>())
                    .any(|g| g.title() == "Language"),
                "the setup's page asks no language: the steps read the one spoken"
            );
            let radio = radio_of(&row);
            assert!(radio.is_focusable());
            radio.set_active(true);
            assert_eq!(ui.processing().active.as_deref(), Some("another-language"));
        });
    }

    #[test]
    fn the_dictation_list_holds_dictation_setups_only() {
        crate::ui::on_gtk_thread(|| {
            let graphs = shipped_with(|graphs| {
                for (id, kind) in [("cap", Kind::Captions), ("files", Kind::File)] {
                    let mut other = Graph::new(id, id, vec![]);
                    other.kind = kind;
                    graphs.graphs.push(other);
                }
                let mut call = Graph::new("call", "Call", vec![]);
                call.source = myna_graphs::graphs::Source::App {
                    name: "Meet".into(),
                };
                graphs.graphs.push(call);
            });
            let (ui, page) = installed(&graphs);
            let mut widgets = Vec::new();
            all(page.upcast_ref(), &mut widgets);
            let named = |id: &str| widgets.iter().any(|w| w.widget_name() == id);
            assert!(!named("cap") && !named("files"));
            assert!(!named("call"), "a setup that cannot run yet is not listed");
            assert!(ui.processing().graphs.iter().any(|g| g.id == "call"));
            assert_ne!(ui.processing().active.as_deref(), Some("cap"));
        });
    }
}
