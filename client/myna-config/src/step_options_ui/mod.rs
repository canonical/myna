//! The page of a step's settings: one libadwaita row per declared option,
//! drawn from `step_options::page`. Every change is stored at once; a Reset
//! or a deleted row leaves a toast with Undo. What each row shows and what
//! each control changes is `step_options`' business, never decided here.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::{Rc, Weak};

use gtk4 as gtk;
use gtk4::glib;
use libadwaita as adw;
use libadwaita::prelude::*;

use myna_graphs::step_options::{Invalid, Kind, OptionSpec};
use myna_graphs::text_wire::Task;

use crate::processing_ui::ProcessingUi;
use myna_control::graph_edit::Edit;
use myna_control::step_options::{self as model, Change, Row, SecretId, SecretStore};

mod command_output;
mod focus;
mod renderer;
mod table;

use focus::{focus_again, renamed, scrolled};

/// A registered editor receives the standard row and a validated immediate
/// apply callback. It owns its labels, keyboard traversal and narrow layout,
/// just like the generic controls; it must not retain the page strongly.
pub(crate) type CustomEditor = Rc<dyn Fn(&Row, ApplyValue) -> gtk::Widget>;
pub(crate) type ApplyValue = Rc<dyn Fn(String) -> Result<(), Invalid>>;
pub(crate) type CustomEditors = BTreeMap<String, CustomEditor>;

pub(crate) struct StepSettings {
    custom: CustomEditors,
    ui: Weak<ProcessingUi>,
    setup: String,
    index: usize,
    task: Task,
    title: String,
    secrets: Rc<dyn SecretStore>,
    page: adw::NavigationPage,
    content: adw::PreferencesPage,
    search: gtk::SearchEntry,
    search_group: adw::PreferencesGroup,
    groups: RefCell<Vec<adw::PreferencesGroup>>,
    /// Each top-level option's row and its widget, for the search.
    shown: RefCell<Vec<(Row, gtk::Widget)>>,
}

/// Push the settings page of step `index` of setup `id`, if its provider
/// declares any.
pub(crate) fn open(ui: &Rc<ProcessingUi>, id: &str, index: usize) {
    open_with(ui, id, index, myna_control::secret_store::keyring());
}

pub(crate) fn open_with(
    ui: &Rc<ProcessingUi>,
    id: &str,
    index: usize,
    secrets: Rc<dyn SecretStore>,
) -> Option<Rc<StepSettings>> {
    open_with_editors(ui, id, index, secrets, CustomEditors::new())
}

/// Explicit host registration is the only custom-widget dispatch path. A
/// provider cannot cause code loading by declaring a widget identifier.
pub(crate) fn open_with_editors(
    ui: &Rc<ProcessingUi>,
    id: &str,
    index: usize,
    secrets: Rc<dyn SecretStore>,
    custom: CustomEditors,
) -> Option<Rc<StepSettings>> {
    let graph = ui.processing().graph(id).cloned()?;
    let step = graph.steps.get(index)?;
    let world = ui.world();
    let mut task = world
        .task(&step.task)
        .filter(|t| !t.options.is_empty())?
        .clone();
    omit_unregistered(&mut task.options, &custom);
    let title = world.label(&step.task);

    let search = gtk::SearchEntry::builder()
        .placeholder_text(gettextrs::gettext("Search settings"))
        .hexpand(true)
        .build();
    search.update_property(&[gtk::accessible::Property::Label(&gettextrs::gettext(
        "Search settings",
    ))]);
    let search_group = adw::PreferencesGroup::new();
    search_group.add(&search);
    let content = adw::PreferencesPage::new();
    let page = crate::processing_ui::subpage(&title, &content);
    let this = Rc::new(StepSettings {
        custom,
        ui: Rc::downgrade(ui),
        setup: id.to_owned(),
        index,
        task,
        title,
        secrets,
        page,
        content,
        search,
        search_group,
        groups: RefCell::default(),
        shown: RefCell::default(),
    });
    this.search.connect_search_changed({
        let this = Rc::downgrade(&this);
        move |_| {
            if let Some(this) = this.upgrade() {
                this.filter();
            }
        }
    });
    this.rebuild(None);
    ui.nav().push(&this.page);
    // Its widgets reach it only weakly; the page is what keeps it alive,
    // until the user leaves it.
    let kept = RefCell::new(Some(Rc::clone(&this)));
    this.page.connect_hidden(move |_| {
        kept.borrow_mut().take();
    });
    Some(this)
}

/// Keep unsupported editors out of the model as well as the rendered page,
/// so search and Reset All only consider options the user can actually edit.
fn omit_unregistered(options: &mut [OptionSpec], custom: &CustomEditors) {
    for option in options {
        if option.kind == Kind::Custom && !custom.contains_key(&option.widget) {
            option.kind = Kind::Unknown;
        }
        omit_unregistered(&mut option.options, custom);
    }
}

impl StepSettings {
    fn ui(&self) -> Option<Rc<ProcessingUi>> {
        self.ui.upgrade()
    }

    fn params(&self) -> BTreeMap<String, String> {
        let ui = self.ui();
        let graph = ui.and_then(|ui| ui.processing().graph(&self.setup).cloned());
        graph
            .and_then(|g| g.steps.get(self.index).map(|s| s.params.clone()))
            .unwrap_or_default()
    }

    fn language(&self) -> String {
        let Some(ui) = self.ui() else {
            return String::new();
        };
        let own = ui
            .processing()
            .graph(&self.setup)
            .map(|g| g.language.clone());
        match own.filter(|l| !l.is_empty()) {
            Some(own) => own,
            None => ui.dictated().language,
        }
    }

    fn secret_id(&self, key: &str) -> SecretId {
        SecretId {
            setup: self.setup.clone(),
            task: self.task.task.clone(),
            key: key.to_owned(),
        }
    }

    fn view(&self) -> model::Page {
        let secret_set = |key: &str| self.secrets.is_set(&self.secret_id(key));
        model::page(
            &self.task,
            &self.title,
            &self.params(),
            &self.language(),
            &secret_set,
        )
    }

    fn store(&self, params: BTreeMap<String, String>) {
        if let Some(ui) = self.ui() {
            let change = Edit::Params {
                step: self.index,
                params,
            };
            crate::graph_editor_ui::edit(&self.ui, &self.setup, change);
            drop(ui);
        }
    }

    /// Make `change`, store it and redraw. Refused with why when a value is
    /// not accepted; nothing is stored then.
    #[expect(
        clippy::needless_pass_by_value,
        reason = "takes Change by value for concise call sites"
    )]
    pub(crate) fn change(self: &Rc<Self>, change: Change) -> Result<(), Invalid> {
        let before = self.params();
        let applied = model::apply(&self.task, &self.language(), &before, change.clone())?;
        if matches!(change, Change::Reset { .. } | Change::ResetAll) {
            self.clear_secrets(&change);
        }
        self.store(applied.values);
        self.rebuild(self.focus_name().map(|name| renamed(name, &change)));
        if !applied.said.is_empty() {
            self.toast(&applied.said, applied.undo.then_some(before));
        }
        Ok(())
    }

    fn clear_secrets(&self, change: &Change) {
        let keys = match change {
            Change::Reset { key } => vec![key.clone()],
            Change::Set { .. } | Change::ResetAll | Change::Table { .. } => {
                model::secret_keys(&self.task)
            }
        };
        for key in keys {
            let id = self.secret_id(&key);
            if self.secrets.is_set(&id) {
                if let Err(e) = self.secrets.clear(&id) {
                    glib::g_warning!(crate::LOG_DOMAIN, "secret not cleared: {e}");
                }
            }
        }
    }

    fn toast(self: &Rc<Self>, text: &str, undo: Option<BTreeMap<String, String>>) {
        let Some(ui) = self.ui() else { return };
        let toast = if undo.is_some() {
            crate::ui::undo_toast(text)
        } else {
            adw::Toast::new(text)
        };
        if let Some(before) = undo {
            toast.connect_button_clicked({
                let this = Rc::downgrade(self);
                move |_| {
                    if let Some(this) = this.upgrade() {
                        this.store(before.clone());
                        this.rebuild(None);
                    }
                }
            });
        }
        ui.toast(toast);
    }

    /// `then`, run once focus has arrived where it is going. A field left
    /// is stored and redrawn only then: a redraw while GTK is still moving
    /// focus destroys the widget it is moving to, and focus is lost. Holds
    /// the page, which Back drops before then.
    fn once_focus_moved(self: &Rc<Self>, then: Rc<dyn Fn()>) -> Rc<dyn Fn()> {
        let this = Rc::downgrade(self);
        Rc::new(move || {
            let (this, then) = (this.upgrade(), Rc::clone(&then));
            glib::idle_add_local_once(move || {
                then();
                drop(this);
            });
        })
    }

    /// The setting that holds focus. A field's own focus sits on the text
    /// inside it, which has no name of its own.
    fn focus_name(&self) -> Option<String> {
        let mut at = RootExt::focus(&self.page.root()?);
        while let Some(widget) = at {
            let name = widget.widget_name();
            if name.starts_with("opt-") {
                return Some(name.to_string());
            }
            at = widget.parent();
        }
        None
    }

    /// Redraw from what is stored, then give focus back.
    fn rebuild(self: &Rc<Self>, focus: Option<String>) {
        use std::fmt::Write as _;
        let page = self.view();
        let selection = self
            .page
            .root()
            .and_then(|root| RootExt::focus(&root))
            .and_downcast::<gtk::Text>()
            .map(|text| {
                text.selection_bounds()
                    .unwrap_or_else(|| (text.position(), text.position()))
            });
        // Taking the groups out scrolls to the top.
        let scroll = scrolled(self.content.upcast_ref()).map(|s| s.vadjustment());
        let at = scroll.as_ref().map(gtk::Adjustment::value);
        for group in self.groups.borrow_mut().drain(..) {
            self.content.remove(&group);
        }
        let head = adw::PreferencesGroup::new();
        let mut description = myna_control::markup::escape_markup(&page.description);
        if let Some((before, after)) = &page.example {
            let _written = write!(
                description,
                "\n\u{201c}{}\u{201d} \u{2192} {}",
                myna_control::markup::escape_markup(&before.replace('\n', " \u{23ce} ")),
                myna_control::markup::escape_markup(&after.replace('\n', " \u{23ce} ")),
            );
        }
        head.set_description(Some(&description));
        let options = adw::PreferencesGroup::new();
        let mut shown = Vec::new();
        for row in &page.rows {
            let Some(widget) = self.widget(row) else {
                continue;
            };
            options.add(&widget);
            shown.push((row.clone(), widget));
        }
        let reset = gtk::Button::builder()
            .label(gettextrs::gettext("Reset All"))
            .halign(gtk::Align::Center)
            .sensitive(page.changed)
            .build();
        reset.add_css_class("pill");
        reset.set_widget_name("opt-reset-all");
        reset.connect_clicked({
            let this = Rc::downgrade(self);
            move |_| {
                if let Some(this) = this.upgrade() {
                    drop(this.change(Change::ResetAll));
                }
            }
        });
        let foot = adw::PreferencesGroup::new();
        foot.add(&reset);

        if self.search_group.parent().is_some() {
            self.content.remove(&self.search_group);
        }
        self.search_group.set_visible(page.searchable);
        self.content.add(&head);
        self.content.add(&self.search_group);
        self.content.add(&options);
        self.content.add(&foot);
        *self.groups.borrow_mut() = vec![head, options, foot];
        *self.shown.borrow_mut() = shown;
        self.filter();
        if let Some(widget) = focus
            .and_then(|name| crate::graph_editor_ui::find_named(self.content.upcast_ref(), &name))
        {
            focus_again(&widget, selection);
        }
        if let (Some(scroll), Some(at)) = (scroll, at) {
            // Once the new rows have their height.
            glib::idle_add_local_once(move || scroll.set_value(at));
        }
    }

    fn filter(&self) {
        let query = self.search.text().to_string();
        let searching = self.search_group.is_visible();
        for (row, widget) in self.shown.borrow().iter() {
            widget.set_visible(!searching || model::matches(row, &query));
        }
    }
}

/// The key a row changes and how it builds the change.
pub(super) fn set_closure(row: &Row) -> (String, impl Fn(String) -> Change + Clone + use<>) {
    let key = row.key.clone();
    let at = key.clone();
    (key, move |value| Change::Set {
        key: at.clone(),
        value,
    })
}

#[cfg(test)]
pub(crate) mod tests;
