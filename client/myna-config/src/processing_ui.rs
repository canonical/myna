//! The Processing tab: the saved chains as a radio list, None first, each
//! saying what it does and whether it runs as things stand. Picking one
//! writes `active-chain`; every write goes straight to the store, which the
//! daemon reads, and the list follows the store and the daemon's
//! `TextModels` whoever changes them.

use std::cell::RefCell;
use std::rc::Rc;

use gtk4 as gtk;
use gtk4::glib;
use libadwaita as adw;
use libadwaita::prelude::*;

use gio::prelude::SettingsExt;
use myna_core::chains::{Chain, Processing};
use myna_core::text::Tongue;
use myna_core::text_wire::Served;

use crate::chain_view::{self, State, World};

pub struct ProcessingUi {
    pub(crate) settings: gio::Settings,
    pub(crate) nav: adw::NavigationView,
    pub(crate) overlay: adw::ToastOverlay,
    group: adw::PreferencesGroup,
    rows: RefCell<Vec<adw::ActionRow>>,
    pub(crate) served: RefCell<Vec<Served>>,
    pub(crate) editor: RefCell<Option<crate::chain_editor_ui::Editor>>,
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
        });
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
                    *ui.served.borrow_mut() = served;
                    ui.refresh();
                }
            }
        });
        ui.refresh();
        ui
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

    pub fn world(&self) -> World {
        World::new(&self.served.borrow())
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
            row.1.set_group(Some(&rows[0].1));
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
