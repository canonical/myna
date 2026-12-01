//! The Processing tab: the saved chains as a radio list, None first, each
//! saying what it does and whether it runs as things stand. Picking one
//! writes `active-chain`; every write goes straight to the store, which the
//! daemon reads, and the list follows the store and the daemon's
//! `TextModels` whoever changes them. Below it, the way to the add-ons.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::Arc;

use gtk4 as gtk;
use gtk4::glib;
use libadwaita as adw;
use libadwaita::prelude::*;

use gio::prelude::SettingsExt;
use myna_core::chains::{Chain, Processing};
use myna_core::text::Tongue;
use myna_core::text_wire::Served;

use crate::adapters::snapd_client::{SnapdReads, UnixSocketSnapdClient};
use crate::adapters::system_configurator::PkexecSystemConfigurator;
use crate::chain_view::{self, State, World};
use crate::command::{CancellationToken, GioCommandRunner};
use crate::markup::escape_markup;
use crate::ports::{SystemConfigurator, SystemConfiguratorError};
use crate::text_install::{self, Standing};
use crate::ui::installing_text;

/// What to do to an add-on.
pub enum Action {
    /// Install these downloads, or with none the add-on alone.
    Install(Vec<String>),
    /// Remove this download, or with none the whole add-on.
    Remove(Option<String>),
}

pub struct ProcessingUi {
    pub(crate) settings: gio::Settings,
    pub(crate) nav: adw::NavigationView,
    pub(crate) overlay: adw::ToastOverlay,
    group: adw::PreferencesGroup,
    rows: RefCell<Vec<adw::ActionRow>>,
    pub(crate) served: RefCell<Vec<Served>>,
    pub(crate) editor: RefCell<Option<crate::chain_editor_ui::Editor>>,
    /// Each curated provider snap's standing, as snapd last said.
    pub(crate) standings: RefCell<BTreeMap<String, Standing>>,
    /// The add-on being installed or removed; one at a time.
    busy: RefCell<Option<String>>,
    /// The percentage of the busy add-on's current download, and the
    /// labels showing it.
    progress: Cell<Option<u8>>,
    meters: RefCell<Vec<glib::WeakRef<gtk::Label>>>,
    pub(crate) managing: RefCell<Option<Rc<crate::addons_ui::Manage>>>,
    /// Never shown: every row's radio joins its group, so None draws as a
    /// radio even with no chain beside it.
    radios: gtk::CheckButton,
}

impl ProcessingUi {
    /// Fill `nav` with the tab, following `settings` and the daemon.
    pub fn install(
        nav: &adw::NavigationView,
        overlay: &adw::ToastOverlay,
        settings: gio::Settings,
    ) -> Rc<Self> {
        let add = gtk::Button::builder()
            .icon_name("list-add-symbolic")
            .tooltip_text(gettextrs::gettext("New Chain"))
            .valign(gtk::Align::Center)
            .build();
        add.add_css_class("flat");
        add.update_property(&[gtk::accessible::Property::Label(&gettextrs::gettext(
            "New Chain",
        ))]);
        let group = adw::PreferencesGroup::builder()
            .title(gettextrs::gettext("Chains"))
            .description(gettextrs::gettext(
                "What Myna does to your words before typing them.",
            ))
            .header_suffix(&add)
            .build();
        let page = adw::PreferencesPage::new();
        page.add(&group);
        nav.replace(&[adw::NavigationPage::builder()
            .title(gettextrs::gettext("Processing"))
            .child(&page)
            .build()]);
        let ui = Rc::new(Self {
            settings,
            nav: nav.clone(),
            overlay: overlay.clone(),
            group,
            rows: RefCell::default(),
            served: RefCell::default(),
            editor: RefCell::default(),
            standings: RefCell::default(),
            busy: RefCell::default(),
            progress: Cell::default(),
            meters: RefCell::default(),
            managing: RefCell::default(),
            radios: gtk::CheckButton::new(),
        });
        let addons = adw::PreferencesGroup::new();
        addons.add(&crate::addons_ui::entry_row(&ui));
        page.add(&addons);
        add.connect_clicked({
            let ui = Rc::downgrade(&ui);
            move |_| {
                if let Some(ui) = ui.upgrade() {
                    ui.add_chain();
                }
            }
        });
        myna_core::chains::on_change_event(&ui.settings, {
            let ui = Rc::downgrade(&ui);
            move |_| {
                if let Some(ui) = ui.upgrade() {
                    ui.refresh();
                }
            }
        });
        crate::text_models::follow({
            let ui = Rc::downgrade(&ui);
            move |served| {
                if let Some(ui) = ui.upgrade() {
                    if *ui.served.borrow() != served {
                        *ui.served.borrow_mut() = served;
                        ui.refresh();
                    }
                }
            }
        });
        ui.refresh();
        ui.rediscover();
        ui
    }

    /// Ask snapd where each curated provider snap stands, then show it.
    pub fn read_standings(self: &Rc<Self>) {
        let ui = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let (snapd, token) = (UnixSocketSnapdClient::new(), CancellationToken::new());
            let installed = snapd.installed_snaps(token.clone()).await;
            let connections = snapd.content_connections(token.clone()).await;
            let network = snapd.network_snaps(token).await.unwrap_or_default();
            let Some(ui) = ui.upgrade() else { return };
            match (installed, connections) {
                (Ok(installed), Ok(connections)) => {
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

    pub fn busy(&self) -> bool {
        self.busy.borrow().is_some()
    }

    pub fn busy_with(&self, snap: &str) -> bool {
        self.busy.borrow().as_deref() == Some(snap)
    }

    /// What an install under way shows: how much of its current download
    /// has arrived, while one runs, and a spinner.
    pub fn meter(&self) -> gtk::Box {
        let label = gtk::Label::new(Some(&installing_text(self.progress.get())));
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
        let ui = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let configurator = PkexecSystemConfigurator::new(Arc::new(GioCommandRunner));
            loop {
                crate::backend_ui::glib_sleep(std::time::Duration::from_millis(500)).await;
                let changes = configurator
                    .changes_in_progress(CancellationToken::new())
                    .await;
                let Some(ui) = ui.upgrade().filter(|ui| ui.busy_with(&snap)) else {
                    return;
                };
                if let Ok(changes) = changes {
                    ui.set_progress(text_install::download_percent(&changes, &snap));
                }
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

    pub fn run_install(self: &Rc<Self>, install: crate::chain_edit::Install) {
        self.change_addon(&install.snap, Action::Install(install.components));
    }

    /// Install or remove part of the add-on `snap`. One prompt; a
    /// dismissed one changes nothing and says nothing.
    pub fn change_addon(self: &Rc<Self>, snap: &str, action: Action) {
        if self.busy() {
            return;
        }
        *self.busy.borrow_mut() = Some(snap.to_owned());
        self.progress.set(None);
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
            let configurator = PkexecSystemConfigurator::new(Arc::new(GioCommandRunner));
            let follow = crate::snap_install::Follow {
                interval: std::time::Duration::from_secs(1),
                sleep: &crate::backend_ui::glib_sleep,
                cancellation: CancellationToken::new(),
            };
            let dictating = async {
                let state = crate::text_models::state().await;
                state.is_some_and(|state| text_install::dictating(&state))
            };
            let (outcome, heading) = match &action {
                Action::Install(components) => (
                    text_install::install(
                        &configurator,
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
                Action::Remove(component) => (
                    text_install::remove(
                        &configurator,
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
            *ui.busy.borrow_mut() = None;
            match outcome {
                Ok(()) | Err(SystemConfiguratorError::Cancelled) => {}
                Err(error) => {
                    glib::g_message!(crate::LOG_DOMAIN, "add-on {snap} failed: {error}");
                    let addon = crate::addons::addon(&snap);
                    let name = addon.map_or_else(|| snap.clone(), |a| gettextrs::gettext(&a.name));
                    ui.toast_report(
                        heading.replace("{addon}", &name),
                        crate::backend_ui::system_failure_summary(&error),
                        crate::backend_ui::system_error_details(&error),
                    );
                }
            }
            ui.refresh();
            ui.read_standings();
            crate::text_models::scan();
        });
    }

    /// Read again what snapd and the daemon's providers say, for a change
    /// made elsewhere: the window calls it whenever it regains focus.
    pub fn rediscover(self: &Rc<Self>) {
        self.read_standings();
        crate::text_models::scan();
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
                crate::ui::OperationErrorDialog::new(&heading, &summary, &details)
                    .present(Some(overlay.upcast_ref::<gtk::Widget>()));
            }
        });
        self.overlay.add_toast(toast);
    }

    /// Whether any of `snaps` can reach the internet.
    pub fn reaches_network<'a>(&self, mut snaps: impl Iterator<Item = &'a String>) -> bool {
        let standings = self.standings.borrow();
        snaps.any(|snap| standings.get(snap).is_some_and(|s| s.network))
    }

    pub fn processing(&self) -> Processing {
        Processing::read(&self.settings)
    }

    /// Store `processing`; the views follow once the store has it.
    pub fn write(&self, processing: &Processing) {
        if let Err(e) = processing.write(&self.settings) {
            glib::g_warning!(crate::LOG_DOMAIN, "chains not saved: {e}");
            self.overlay.add_toast(adw::Toast::new(&gettextrs::gettext(
                "Could not save the change",
            )));
        }
    }

    /// The type of the dictated text, as the daemon reads it.
    pub fn dictated(&self) -> Tongue {
        let language = self.settings.string(myna_core::settings::KEY_LANGUAGE);
        myna_core::language::dictated(Some(language.as_str()).filter(|l| !l.is_empty()))
    }

    /// What can be offered: what is served, then the catalog's rest.
    pub fn world(&self) -> World {
        World::new(&crate::addons::merged(&self.served.borrow()))
    }

    fn add_chain(self: &Rc<Self>) {
        let mut processing = self.processing();
        let id = glib::uuid_string_random().to_string();
        processing.chains.push(Chain {
            id: id.clone(),
            name: gettextrs::gettext("New chain"),
            steps: Vec::new(),
        });
        self.write(&processing);
        crate::chain_editor_ui::open(self, &id);
    }

    fn refresh(self: &Rc<Self>) {
        for row in self.rows.borrow_mut().drain(..) {
            self.group.remove(&row);
        }
        let processing = self.processing();
        let (world, dictated) = (self.world(), self.dictated());
        let none = self.row(
            &gettextrs::gettext("None"),
            &gettextrs::gettext("Types your words as heard"),
            None,
        );
        let active = processing.active().map(|chain| chain.id.clone());
        none.1.set_active(active.is_none());
        let mut rows = vec![none];
        for chain in &processing.chains {
            let lines = chain_view::lines(chain, &dictated, &world);
            let row = self.row(
                &chain.name,
                &summary(chain, &lines, &world),
                Some(&chain.id),
            );
            row.1
                .set_active(active.as_deref() == Some(chain.id.as_str()));
            let edit = gtk::Button::builder()
                .icon_name("go-next-symbolic")
                .tooltip_text(gettextrs::gettext("Edit Chain"))
                .valign(gtk::Align::Center)
                .build();
            edit.add_css_class("flat");
            edit.update_property(&[gtk::accessible::Property::Label(&gettextrs::gettext(
                "Edit Chain",
            ))]);
            edit.connect_clicked({
                let (ui, id) = (Rc::downgrade(self), chain.id.clone());
                move |_| {
                    if let Some(ui) = ui.upgrade() {
                        crate::chain_editor_ui::open(&ui, &id);
                    }
                }
            });
            row.0.add_suffix(&edit);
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
                    let mut processing = ui.processing();
                    let id = Some(id.as_str()).filter(|id| !id.is_empty());
                    if processing.active.as_deref() != id && processing.activate(id) {
                        ui.write(&processing);
                    }
                }
            });
        }
        *self.rows.borrow_mut() = rows.into_iter().map(|(row, _)| row).collect();
        crate::chain_editor_ui::refresh(self);
        crate::addons_ui::refresh(self);
    }

    /// A radio row; one for a chain is named by its id.
    fn row(
        &self,
        title: &str,
        subtitle: &str,
        id: Option<&str>,
    ) -> (adw::ActionRow, gtk::CheckButton) {
        let check = gtk::CheckButton::builder()
            .valign(gtk::Align::Center)
            .group(&self.radios)
            .build();
        let row = adw::ActionRow::builder()
            .title(title)
            .subtitle(subtitle)
            .use_markup(false)
            .activatable_widget(&check)
            .name(id.unwrap_or_default())
            .build();
        row.add_prefix(&check);
        self.group.add(&row);
        (row, check)
    }
}

/// A page pushed over the tab. The window's header holds the tab switcher,
/// so this one holds only the way back.
pub fn subpage(title: &str, content: &adw::PreferencesPage) -> adw::NavigationPage {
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

/// A chain's steps in a line, and what stops it running, if anything.
fn summary(chain: &Chain, lines: &[chain_view::Line], world: &World) -> String {
    let steps: Vec<String> = chain
        .steps
        .iter()
        .filter(|step| step.on)
        .map(|step| match step.params.get("to") {
            Some(to) => format!(
                "{} · {}",
                world.label(&step.task),
                chain_view::tongue_name(to)
            ),
            None => world.label(&step.task),
        })
        .collect();
    let what = if steps.is_empty() {
        gettextrs::gettext("No steps")
    } else {
        steps.join(" → ")
    };
    if chain_view::ready(lines) {
        what
    } else if lines
        .iter()
        .any(|line| matches!(line.state, State::Needs(_)))
    {
        // TRANSLATORS: a chain's steps, then why it does not run yet.
        let frame = gettextrs::gettext("{steps} (needs a download)");
        frame.replace("{steps}", &what)
    } else {
        // TRANSLATORS: a chain's steps, then why some do not run.
        let frame = gettextrs::gettext("{steps} (some steps cannot run)");
        frame.replace("{steps}", &what)
    }
}

/// Name a labelled button for assistive technology: it otherwise takes its
/// label's name, which its row's other buttons may share.
pub fn name_button(button: &gtk::Button, name: &str) {
    button.reset_relation(gtk::AccessibleRelation::LabelledBy);
    button.update_property(&[gtk::accessible::Property::Label(name)]);
}
