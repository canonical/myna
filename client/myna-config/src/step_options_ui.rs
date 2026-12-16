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

use myna_graphs::step_options::{Invalid, Kind};
use myna_graphs::table_diff::State;
use myna_graphs::text_wire::Task;

use crate::graph_edit::Edit;
use crate::processing_ui::ProcessingUi;
use crate::step_options::{
    self as model, Body, Change, GroupView, Row, SecretId, SecretStore, TableBody, TableEdit,
    TableRowView,
};

pub(crate) struct StepSettings {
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
    open_with(ui, id, index, crate::secret_store::keyring());
}

pub(crate) fn open_with(
    ui: &Rc<ProcessingUi>,
    id: &str,
    index: usize,
    secrets: Rc<dyn SecretStore>,
) -> Option<Rc<StepSettings>> {
    let graph = ui.processing().graph(id).cloned()?;
    let step = graph.steps.get(index)?;
    let world = ui.world();
    let task = world
        .task(&step.task)
        .filter(|t| !t.options.is_empty())?
        .clone();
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
        let toast = adw::Toast::new(text);
        if let Some(before) = undo {
            toast.set_button_label(Some(&gettextrs::gettext("Undo")));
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
        let mut description = crate::markup::escape_markup(&page.description);
        if let Some((before, after)) = &page.example {
            let _written = write!(
                description,
                "\n\u{201c}{}\u{201d} \u{2192} {}",
                crate::markup::escape_markup(&before.replace('\n', " \u{23ce} ")),
                crate::markup::escape_markup(&after.replace('\n', " \u{23ce} ")),
            );
        }
        head.set_description(Some(&description));
        let options = adw::PreferencesGroup::new();
        let mut shown = Vec::new();
        for row in &page.rows {
            let widget = self.widget(row);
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

    /// The row's "Changed" in words and its Reset, at the end of `row`.
    fn marks(self: &Rc<Self>, row: &Row) -> gtk::Box {
        let marks = gtk::Box::builder()
            .spacing(6)
            .valign(gtk::Align::Center)
            .build();
        if row.changed {
            let changed = gtk::Label::new(Some(&gettextrs::gettext("Changed")));
            changed.add_css_class("dim-label");
            marks.append(&changed);
            let reset = gtk::Button::builder()
                .icon_name("edit-undo-symbolic")
                .tooltip_text(gettextrs::gettext("Reset"))
                .valign(gtk::Align::Center)
                .build();
            reset.add_css_class("flat");
            // TRANSLATORS: a button's name; {setting} is a setting's name.
            let name = gettextrs::gettext("Reset {setting}").replace("{setting}", &row.title);
            crate::processing_ui::name_button(&reset, &name);
            reset.set_widget_name(&format!("opt-{}-reset", row.key));
            let key = row.key.clone();
            reset.connect_clicked({
                let this = Rc::downgrade(self);
                move |_| {
                    if let Some(this) = this.upgrade() {
                        drop(this.change(Change::Reset { key: key.clone() }));
                    }
                }
            });
            marks.append(&reset);
        }
        marks
    }

    fn rejected(&self, widget: &impl IsA<gtk::Widget>, why: &Invalid) {
        widget.add_css_class("error");
        let text = model::invalid_text(why);
        widget.set_tooltip_text(Some(&text));
        if let Some(ui) = self.ui() {
            ui.toast(adw::Toast::new(&text));
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "pre-existing long function; tracked for burn-down in split-config-monoliths-and-tighten-layering"
    )]
    fn widget(self: &Rc<Self>, row: &Row) -> gtk::Widget {
        let name = format!("opt-{}", row.key);
        let help = crate::markup::escape_markup(&row.help);
        let widget: gtk::Widget = match &row.body {
            Body::Switch(on) => {
                let switch = adw::SwitchRow::builder()
                    .title(crate::markup::escape_markup(&row.title))
                    .subtitle(&help)
                    .active(*on)
                    .build();
                switch.add_suffix(&self.marks(row));
                switch.connect_active_notify({
                    let (this, change) = (Rc::downgrade(self), set_closure(row));
                    move |switch| {
                        let value = if switch.is_active() { "true" } else { "false" };
                        if let Some(this) = this.upgrade() {
                            if this.params_value(&change.0) != value {
                                drop(this.change(change.1(value.to_owned())));
                            }
                        }
                    }
                });
                switch.upcast()
            }
            Body::Choice { choices, selected } => {
                let labels: Vec<&str> = choices.iter().map(|(_, l)| l.as_str()).collect();
                let combo = adw::ComboRow::builder()
                    .title(crate::markup::escape_markup(&row.title))
                    .build();
                if row.plugins {
                    // The model in use stays whole under the name, beside
                    // the way to more of them; the help is its tooltip.
                    combo.set_use_subtitle(true);
                    combo.set_tooltip_text(Some(&row.help));
                    crate::processing_ui::describe(combo.upcast_ref(), &row.help);
                } else {
                    combo.set_subtitle(&help);
                }
                combo.set_model(Some(&gtk::StringList::new(&labels)));
                combo.set_selected(u32::try_from(*selected).unwrap_or(0));
                combo.add_suffix(&self.marks(row));
                if row.plugins {
                    combo.add_suffix(&self.plugins_button());
                }
                let values: Vec<String> = choices.iter().map(|(v, _)| v.clone()).collect();
                combo.connect_selected_notify({
                    let (this, selected) = (Rc::downgrade(self), *selected);
                    let change = set_closure(row);
                    move |combo| {
                        let at = usize::try_from(combo.selected()).unwrap_or(usize::MAX);
                        if at != selected {
                            if let (Some(this), Some(value)) = (this.upgrade(), values.get(at)) {
                                drop(this.change(change.1(value.clone())));
                            }
                        }
                    }
                });
                combo.upcast()
            }
            Body::Set(items) => self.set_row(row, items),
            Body::Text {
                text,
                multiline: false,
            } => {
                let entry = adw::EntryRow::builder()
                    .title(crate::markup::escape_markup(&row.title))
                    .text(text)
                    .show_apply_button(true)
                    .build();
                entry.add_suffix(&self.marks(row));
                if !row.help.is_empty() {
                    crate::processing_ui::describe(entry.upcast_ref(), &row.help);
                }
                if let Some(error) = &row.error {
                    entry.add_css_class("error");
                    entry.set_tooltip_text(Some(error));
                }
                entry.connect_apply({
                    let (this, change) = (Rc::downgrade(self), set_closure(row));
                    move |entry| {
                        let Some(this) = this.upgrade() else { return };
                        let text = entry.text().to_string();
                        if let Err(why) = this.change(change.1(text)) {
                            this.rejected(entry, &why);
                        }
                    }
                });
                entry.upcast()
            }
            Body::Text {
                text,
                multiline: true,
            } => self.multiline(row, text),
            Body::Number {
                value,
                min,
                max,
                step,
                digits,
                unit,
            } => {
                let adjustment = gtk::Adjustment::new(*value, *min, *max, *step, *step * 10.0, 0.0);
                let spin = adw::SpinRow::new(Some(&adjustment), *step, *digits);
                spin.set_title(&crate::markup::escape_markup(&row.title));
                spin.set_subtitle(&help);
                if !unit.is_empty() {
                    let unit = gtk::Label::new(Some(unit));
                    unit.add_css_class("dim-label");
                    spin.add_suffix(&unit);
                }
                spin.add_suffix(&self.marks(row));
                let digits = *digits;
                spin.connect_value_notify({
                    let (this, was, change) = (Rc::downgrade(self), *value, set_closure(row));
                    move |spin| {
                        if (spin.value() - was).abs() < 1e-9 {
                            return;
                        }
                        if let Some(this) = this.upgrade() {
                            let text = format!(
                                "{:.*}",
                                usize::try_from(digits).unwrap_or(0),
                                spin.value()
                            );
                            drop(this.change(change.1(text)));
                        }
                    }
                });
                spin.upcast()
            }
            Body::Secret { is_set } => self.secret_row(row, *is_set),
            Body::Table(table) => self.table_row(row, table),
            Body::Group { collapsed, rows } => {
                let group = adw::ExpanderRow::builder()
                    .title(crate::markup::escape_markup(&row.title))
                    .subtitle(&help)
                    .expanded(!collapsed)
                    .build();
                for inner in rows {
                    group.add_row(&self.widget(inner));
                }
                group.upcast()
            }
        };
        widget.set_widget_name(&name);
        widget
    }

    /// The way to the Plugins page, at the kind of plugin that gives this step.
    fn plugins_button(self: &Rc<Self>) -> gtk::Button {
        let button = gtk::Button::builder()
            .label(gettextrs::gettext("Manage Plugins"))
            .valign(gtk::Align::Center)
            .build();
        button.add_css_class("flat");
        button.set_widget_name("opt-manage-plugins");
        let (this, category) = (
            Rc::downgrade(self),
            crate::plugins::category_of_task(&self.task.task),
        );
        button.connect_clicked(move |_| {
            if let Some(ui) = this.upgrade().and_then(|this| this.ui()) {
                crate::plugins_ui::open(&ui, category);
            }
        });
        button
    }

    fn params_value(&self, key: &str) -> String {
        let options = &self.task.options;
        let spec = myna_graphs::step_options::find(options, key);
        let default = spec
            .map(myna_graphs::step_options::OptionSpec::default_value)
            .unwrap_or_default();
        self.params().get(key).cloned().unwrap_or(default)
    }

    fn set_row(self: &Rc<Self>, row: &Row, items: &[model::SetItem]) -> gtk::Widget {
        let on = items.iter().filter(|i| i.on).count();
        let expander = adw::ExpanderRow::builder()
            .title(crate::markup::escape_markup(&row.title))
            .subtitle(crate::markup::escape_markup(&if row.help.is_empty() {
                // TRANSLATORS: {on} of {all} choices are turned on.
                gettextrs::gettext("{on} of {all} on")
                    .replace("{on}", &on.to_string())
                    .replace("{all}", &items.len().to_string())
            } else {
                row.help.clone()
            }))
            .expanded(true)
            .build();
        expander.add_suffix(&self.marks(row));
        for (at, item) in items.iter().enumerate() {
            let switch = adw::SwitchRow::builder()
                .title(crate::markup::escape_markup(&item.label))
                .subtitle(crate::markup::escape_markup(&item.help))
                .active(item.on)
                .build();
            switch.set_widget_name(&format!("opt-{}-{}", row.key, item.value));
            let now: Vec<(String, bool)> = items.iter().map(|i| (i.value.clone(), i.on)).collect();
            switch.connect_active_notify({
                let (this, key) = (Rc::downgrade(self), row.key.clone());
                move |switch| {
                    if now.get(at).is_some_and(|item| item.1 == switch.is_active()) {
                        return;
                    }
                    let members: Vec<&str> = now
                        .iter()
                        .enumerate()
                        .filter(|(i, (_, on))| if *i == at { switch.is_active() } else { *on })
                        .map(|(_, (v, _))| v.as_str())
                        .collect();
                    if let Some(this) = this.upgrade() {
                        let change = Change::Set {
                            key: key.clone(),
                            value: members.join(" "),
                        };
                        drop(this.change(change));
                    }
                }
            });
            expander.add_row(&switch);
        }
        expander.upcast()
    }

    fn multiline(self: &Rc<Self>, row: &Row, text: &str) -> gtk::Widget {
        let label = gtk::Label::builder()
            .label(&row.title)
            .xalign(0.0)
            .hexpand(true)
            .css_classes(["heading"])
            .build();
        let view = gtk::TextView::builder()
            .wrap_mode(gtk::WrapMode::WordChar)
            .accepts_tab(false)
            .top_margin(6)
            .bottom_margin(6)
            .left_margin(8)
            .right_margin(8)
            .build();
        view.buffer().set_text(text);
        view.update_property(&[gtk::accessible::Property::Label(&row.title)]);
        let frame = gtk::ScrolledWindow::builder()
            .child(&view)
            .min_content_height(72)
            .max_content_height(200)
            .propagate_natural_height(true)
            .css_classes(["card"])
            .build();
        let head = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        head.append(&label);
        head.append(&self.marks(row));
        let body = gtk::Box::new(gtk::Orientation::Vertical, 6);
        for part in [head.upcast::<gtk::Widget>(), frame.upcast()] {
            body.append(&part);
        }
        if !row.help.is_empty() {
            let help = gtk::Label::builder()
                .label(&row.help)
                .xalign(0.0)
                .wrap(true)
                .css_classes(["dim-label", "caption"])
                .build();
            body.append(&help);
        }
        if let Some(error) = &row.error {
            Self::rejected_label(&body, error);
        }
        body.set_margin_top(10);
        body.set_margin_bottom(10);
        body.set_margin_start(12);
        body.set_margin_end(12);
        let focus = gtk::EventControllerFocus::new();
        let (this, change, was) = (Rc::downgrade(self), set_closure(row), text.to_owned());
        let store: Rc<dyn Fn()> = Rc::new({
            let view = view.clone();
            move || {
                let buffer = view.buffer();
                let text = buffer
                    .text(&buffer.start_iter(), &buffer.end_iter(), false)
                    .to_string();
                if text == was {
                    return;
                }
                if let Some(this) = this.upgrade() {
                    if let Err(why) = this.change(change.1(text)) {
                        this.rejected(&view, &why);
                    }
                }
            }
        });
        let store = self.once_focus_moved(store);
        focus.connect_leave(move |_| store());
        view.add_controller(focus);
        let list_row = adw::PreferencesRow::new();
        list_row.set_child(Some(&body));
        list_row.set_title(&row.title);
        list_row.upcast()
    }

    fn rejected_label(body: &gtk::Box, text: &str) {
        let label = gtk::Label::builder()
            .label(text)
            .xalign(0.0)
            .css_classes(["error", "caption"])
            .build();
        body.append(&label);
    }

    fn secret_row(self: &Rc<Self>, row: &Row, is_set: bool) -> gtk::Widget {
        let title = if is_set {
            // TRANSLATORS: {setting} is a setting's name, such as "API key".
            gettextrs::gettext("{setting} (saved in your keyring)").replace("{setting}", &row.title)
        } else {
            row.title.clone()
        };
        let entry = adw::PasswordEntryRow::builder()
            .title(crate::markup::escape_markup(&title))
            .show_apply_button(true)
            .build();
        entry.add_suffix(&self.marks(row));
        let (this, key) = (Rc::downgrade(self), row.key.clone());
        entry.connect_apply(move |entry| {
            let Some(this) = this.upgrade() else { return };
            let text = entry.text().to_string();
            if text.is_empty() {
                return;
            }
            match this.secrets.set(&this.secret_id(&key), &text) {
                Ok(()) => {
                    entry.set_text("");
                    this.rebuild(Some(format!("opt-{key}")));
                }
                Err(e) => {
                    glib::g_warning!(crate::LOG_DOMAIN, "secret not saved: {e}");
                    if let Some(ui) = this.ui() {
                        ui.toast(adw::Toast::new(&gettextrs::gettext(
                            "Could not save to your keyring",
                        )));
                    }
                }
            }
        });
        entry.upcast()
    }

    fn table_row(self: &Rc<Self>, row: &Row, table: &TableBody) -> gtk::Widget {
        let expander = adw::ExpanderRow::builder()
            .title(crate::markup::escape_markup(&row.title))
            .subtitle(crate::markup::escape_markup(&format!(
                "{} \u{b7} {}",
                crate::step_view::tongue_name(&table.language),
                table.rows.len()
            )))
            .expanded(true)
            .build();
        expander.add_suffix(&self.marks(row));
        let grid = Grid::new(table.columns.len());
        let mut rows = Vec::new();
        let heads: Rc<RefCell<Vec<(String, gtk::Widget)>>> = Rc::default();
        if table.searchable() {
            let filter = gtk::SearchEntry::builder()
                .placeholder_text(gettextrs::gettext("Filter"))
                .hexpand(true)
                .build();
            filter.update_property(&[gtk::accessible::Property::Label(&gettextrs::gettext(
                "Filter",
            ))]);
            let filter_row = adw::PreferencesRow::new();
            filter_row.set_child(Some(&filter));
            filter_row.set_activatable(false);
            expander.add_row(&filter_row);
            let shown: Rc<RefCell<Vec<(TableRowView, gtk::Widget)>>> = Rc::default();
            filter.connect_search_changed({
                let (shown, heads) = (Rc::clone(&shown), Rc::clone(&heads));
                move |filter| {
                    let query = filter.text();
                    for (view, widget) in shown.borrow().iter() {
                        widget.set_visible(view.matches(&query));
                    }
                    for (group, widget) in heads.borrow().iter() {
                        let any = shown
                            .borrow()
                            .iter()
                            .any(|(v, _)| v.group == *group && v.matches(&query));
                        widget.set_visible(any);
                    }
                }
            });
            rows = vec![shown];
        }
        expander.add_row(&Self::header_line(table, &grid));
        let mut under: Option<&str> = None;
        for view in &table.rows {
            if under != Some(view.group.as_str()) {
                under = Some(view.group.as_str());
                if let Some(group) = table.groups.iter().find(|g| g.name == view.group) {
                    let head = Self::group_head(&row.key, group);
                    expander.add_row(&head);
                    heads.borrow_mut().push((group.name.clone(), head));
                }
            }
            let widget = self.table_line(&row.key, table, view, &grid);
            let off = table.groups.iter().any(|g| g.name == view.group && !g.on);
            widget.set_opacity(if off { 0.55 } else { 1.0 });
            expander.add_row(&widget);
            if let Some(shown) = rows.first() {
                shown.borrow_mut().push((view.clone(), widget));
            }
        }
        let add = adw::ActionRow::builder()
            .title(crate::markup::escape_markup(&table.add_label))
            .activatable(true)
            .build();
        add.add_prefix(&gtk::Image::from_icon_name("list-add-symbolic"));
        add.set_widget_name(&format!("opt-{}-add", row.key));
        add.connect_activated({
            let (this, key, expander) =
                (Rc::downgrade(self), row.key.clone(), expander.downgrade());
            let (table, grid) = (table.clone(), grid.clone());
            move |add| {
                let (Some(this), Some(expander)) = (this.upgrade(), expander.upgrade()) else {
                    return;
                };
                add.set_visible(false);
                let (draft, first) = this.draft_line(&key, &table, &grid);
                expander.add_row(&draft);
                // Only now on the page, where it can take focus.
                if let Some(first) = first {
                    first.grab_focus();
                }
            }
        });
        expander.add_row(&add);
        expander.upcast()
    }

    /// The heading above a group's rows: its name, and in words when the
    /// step is not listening for it.
    fn group_head(key: &str, group: &GroupView) -> gtk::Widget {
        let line = gtk::Box::builder().spacing(8).build();
        let name = gtk::Label::builder()
            .label(&group.label)
            .xalign(0.0)
            .hexpand(true)
            .css_classes(["heading"])
            .build();
        line.append(&name);
        let mut spoken = group.label.clone();
        if !group.on {
            // TRANSLATORS: beside a group of commands the step does not
            // listen for; they stay listed so they can be found and edited.
            let off = gettextrs::gettext("Off");
            let note = gtk::Label::builder()
                .label(&off)
                .css_classes(["dim-label", "caption"])
                .build();
            line.append(&note);
            spoken = format!("{spoken}, {off}");
        }
        line.set_margin_top(10);
        line.set_margin_bottom(2);
        line.set_margin_start(12);
        line.set_margin_end(12);
        let row = adw::PreferencesRow::new();
        row.set_activatable(false);
        row.set_focusable(false);
        row.set_title(&spoken);
        row.set_widget_name(&format!("opt-{key}-group-{}", group.name));
        row.set_child(Some(&line));
        row.upcast()
    }

    /// The column names above a table's rows, so an empty table still says
    /// what a row holds. It shares the rows' widths.
    fn header_line(table: &TableBody, grid: &Grid) -> gtk::Widget {
        let labels: Vec<gtk::Widget> = table
            .columns
            .iter()
            .enumerate()
            .map(|(at, column)| {
                let label = gtk::Label::builder()
                    .label(&column.label)
                    .xalign(0.0)
                    .halign(gtk::Align::Start)
                    .wrap(true)
                    .wrap_mode(gtk::pango::WrapMode::Word)
                    .hexpand(at == 0 || column.command_output)
                    .css_classes(["dim-label", "caption-heading"])
                    .build();
                label.upcast()
            })
            .collect();
        let menu = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        let line = grid.line(&labels, menu.upcast_ref());
        line.set_margin_top(6);
        line.set_margin_bottom(2);
        line.set_margin_start(12);
        line.set_margin_end(12);
        let row = adw::PreferencesRow::new();
        row.set_activatable(false);
        row.set_focusable(false);
        row.set_child(Some(&line));
        row.upcast()
    }

    /// A cell widget for each column of a row, `changed` called when the
    /// user has finished with one.
    #[expect(
        clippy::needless_pass_by_value,
        reason = "clones Rc callback into focus and change signal handlers"
    )]
    fn cells(
        self: &Rc<Self>,
        table: &TableBody,
        cells: &[String],
        key: &str,
        slug: &str,
        changed: Rc<dyn Fn()>,
    ) -> Vec<Cell> {
        let mut made = Vec::new();
        let left = self.once_focus_moved(Rc::clone(&changed));
        // The phrase column is as wide as its longest phrase, to a limit.
        let longest = table.rows.iter().map(|r| r.key.chars().count()).max();
        let phrase_width = i32::try_from(longest.unwrap_or(0).clamp(6, 24)).unwrap_or(6);
        for (at, column) in table.columns.iter().enumerate() {
            let text = cells.get(at).cloned().unwrap_or_default();
            let name = format!("opt-{key}-{slug}-{}", column.key);
            let cell = match column.kind {
                Kind::Choice => {
                    let labels: Vec<&str> =
                        column.choices.iter().map(|(_, l)| l.as_str()).collect();
                    let pick = gtk::DropDown::from_strings(&labels);
                    let chosen = column.choices.iter().position(|(v, _)| *v == text);
                    pick.set_selected(u32::try_from(chosen.unwrap_or(0)).unwrap_or(0));
                    pick.set_valign(gtk::Align::Center);
                    pick.connect_selected_notify({
                        let changed = Rc::clone(&changed);
                        move |_| changed()
                    });
                    let values = column.choices.iter().map(|(v, _)| v.clone()).collect();
                    Cell::Pick(pick, values)
                }
                Kind::Boolean => {
                    let check = gtk::CheckButton::new();
                    check.set_active(text == "true");
                    check.set_valign(gtk::Align::Center);
                    check.set_halign(gtk::Align::Start);
                    check.connect_toggled({
                        let changed = Rc::clone(&changed);
                        move |_| changed()
                    });
                    Cell::Check(check)
                }
                Kind::Set
                | Kind::String
                | Kind::Text
                | Kind::Number
                | Kind::Url
                | Kind::Secret
                | Kind::Table
                | Kind::Group
                | Kind::Unknown
                    if column.command_output =>
                {
                    Cell::Output(OutputCell::new(
                        &text,
                        &column.label,
                        &name,
                        Rc::clone(&changed),
                        Rc::clone(&left),
                    ))
                }
                Kind::Set
                | Kind::String
                | Kind::Text
                | Kind::Number
                | Kind::Url
                | Kind::Secret
                | Kind::Table
                | Kind::Group
                | Kind::Unknown => {
                    let entry = gtk::Entry::builder()
                        .text(&text)
                        .width_chars(if at == 0 { phrase_width } else { 6 })
                        .hexpand(at == 0)
                        .build();
                    entry.set_placeholder_text(Some(&column.label));
                    entry.connect_activate({
                        let changed = Rc::clone(&changed);
                        move |_| changed()
                    });
                    let focus = gtk::EventControllerFocus::new();
                    focus.connect_leave({
                        let left = Rc::clone(&left);
                        move |_| left()
                    });
                    entry.add_controller(focus);
                    Cell::Entry(entry)
                }
            };
            let widget = cell.widget();
            widget.set_widget_name(&name);
            widget.update_property(&[gtk::accessible::Property::Label(&column.label)]);
            made.push(cell);
        }
        made
    }

    #[expect(
        clippy::too_many_lines,
        reason = "pre-existing long function; tracked for burn-down in split-config-monoliths-and-tighten-layering"
    )]
    fn table_line(
        self: &Rc<Self>,
        key: &str,
        table: &TableBody,
        view: &TableRowView,
        grid: &Grid,
    ) -> gtk::Widget {
        let line = gtk::Box::new(gtk::Orientation::Vertical, 4);
        let slug = view.key.replace(' ', "_");
        let state = view.state_text();
        let list_row = adw::PreferencesRow::new();
        list_row.set_activatable(false);
        list_row.set_title(&view.key);
        line.set_margin_top(6);
        line.set_margin_bottom(6);
        line.set_margin_start(12);
        line.set_margin_end(12);
        if view.state == State::Removed {
            let top = gtk::Box::builder().spacing(8).build();
            let label = gtk::Label::builder()
                .label(format!(
                    "<s>{}</s>",
                    crate::markup::escape_markup(&view.key)
                ))
                .use_markup(true)
                .xalign(0.0)
                .hexpand(true)
                .css_classes(["dim-label"])
                .build();
            let restore = gtk::Button::with_label(&gettextrs::gettext("Restore"));
            restore.add_css_class("flat");
            restore.set_widget_name(&format!("opt-{key}-{slug}-restore"));
            // TRANSLATORS: a button's name; {row} is the words a row says.
            let name = gettextrs::gettext("Restore {row}").replace("{row}", &view.key);
            crate::processing_ui::name_button(&restore, &name);
            restore.connect_clicked({
                let (this, key, row) = (Rc::downgrade(self), key.to_owned(), view.key.clone());
                move |_| {
                    if let Some(this) = this.upgrade() {
                        let edit = TableEdit::Restore(row.clone());
                        drop(this.change(Change::Table {
                            key: key.clone(),
                            edit,
                        }));
                    }
                }
            });
            top.append(&label);
            top.append(&restore);
            line.append(&top);
            list_row.set_child(Some(&line));
            return list_row.upcast();
        }
        let error = gtk::Label::builder()
            .xalign(0.0)
            .css_classes(["error", "caption"])
            .visible(false)
            .build();
        let shown: Rc<RefCell<Vec<Cell>>> = Rc::default();
        let commit: Rc<dyn Fn()> = {
            let (this, key, was, table) = (
                Rc::downgrade(self),
                key.to_owned(),
                view.clone(),
                table.clone(),
            );
            let (shown, error) = (Rc::clone(&shown), error.clone());
            Rc::new(move || {
                let Some(this) = this.upgrade() else { return };
                let now: Vec<String> = shown.borrow().iter().map(Cell::value).collect();
                if now == was.cells {
                    return;
                }
                let Some((first_cell, rest)) = now.split_first() else {
                    return;
                };
                let edit = TableEdit::Set {
                    was: was.key.clone(),
                    key: first_cell.clone(),
                    value: table.value(rest),
                };
                if let Err(why) = this.change(Change::Table {
                    key: key.clone(),
                    edit,
                }) {
                    error.set_label(&model::invalid_text(&why));
                    error.set_visible(true);
                    if let Some(first) = shown.borrow().first() {
                        first.widget().add_css_class("error");
                    }
                }
            })
        };
        *shown.borrow_mut() = self.cells(table, &view.cells, key, &slug, commit);
        let menu = self.line_menu(key, view, &slug);
        let mut widgets: Vec<gtk::Widget> = shown.borrow().iter().map(Cell::widget).collect();
        if !state.is_empty() {
            let mark = gtk::Label::builder()
                .label(&state)
                .xalign(0.0)
                .css_classes(["dim-label", "caption"])
                .build();
            if let Some(first_widget) = widgets.first_mut() {
                let first = gtk::Box::new(gtk::Orientation::Vertical, 2);
                first.set_hexpand(true);
                first.append(first_widget);
                first.append(&mark);
                *first_widget = first.upcast();
            }
        }
        line.append(&grid.line(&widgets, menu.upcast_ref()));
        line.append(&error);
        list_row.set_child(Some(&line));
        list_row.upcast()
    }

    fn line_menu(self: &Rc<Self>, key: &str, view: &TableRowView, slug: &str) -> gtk::MenuButton {
        let menu = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let button = |label: String, edit: TableEdit, name: &str| {
            let item = gtk::Button::with_label(&label);
            item.add_css_class("flat");
            item.set_widget_name(&format!("opt-{key}-{slug}-{name}"));
            item.connect_clicked({
                let (this, key) = (Rc::downgrade(self), key.to_owned());
                move |item| {
                    if let Some(popover) = item.ancestor(gtk::Popover::static_type()) {
                        if let Ok(popover) = popover.downcast::<gtk::Popover>() {
                            popover.popdown();
                        }
                    }
                    if let Some(this) = this.upgrade() {
                        drop(this.change(Change::Table {
                            key: key.clone(),
                            edit: edit.clone(),
                        }));
                    }
                }
            });
            item
        };
        if matches!(view.state, State::Changed(_)) {
            menu.append(&button(
                gettextrs::gettext("Reset"),
                TableEdit::Reset(view.key.clone()),
                "reset",
            ));
        }
        menu.append(&button(
            gettextrs::gettext("Delete"),
            TableEdit::Delete(view.key.clone()),
            "delete",
        ));
        let popover = gtk::Popover::new();
        popover.set_child(Some(&menu));
        let more = gtk::MenuButton::builder()
            .icon_name("view-more-symbolic")
            .popover(&popover)
            .valign(gtk::Align::Center)
            .build();
        more.add_css_class("flat");
        // TRANSLATORS: a menu button's name; {row} is the words a row says.
        let name = gettextrs::gettext("Actions for {row}").replace("{row}", &view.key);
        more.update_property(&[gtk::accessible::Property::Label(&name)]);
        more.set_widget_name(&format!("opt-{key}-{slug}-menu"));
        more
    }

    /// A blank row to type a new phrase into.
    /// The row, and the cell to type in first.
    fn draft_line(
        self: &Rc<Self>,
        key: &str,
        table: &TableBody,
        grid: &Grid,
    ) -> (gtk::Widget, Option<gtk::Widget>) {
        let blank: Vec<String> = table.columns.iter().map(|c| c.default.clone()).collect();
        let error = gtk::Label::builder()
            .xalign(0.0)
            .css_classes(["error", "caption"])
            .visible(false)
            .build();
        let shown: Rc<RefCell<Vec<Cell>>> = Rc::default();
        let add = gtk::Button::with_label(&gettextrs::gettext("Add"));
        add.add_css_class("suggested-action");
        add.set_widget_name(&format!("opt-{key}-new-add"));
        let commit: Rc<dyn Fn()> = {
            let (this, key, table) = (Rc::downgrade(self), key.to_owned(), table.clone());
            let (shown, error) = (Rc::clone(&shown), error.clone());
            Rc::new(move || {
                let Some(this) = this.upgrade() else { return };
                let now: Vec<String> = shown.borrow().iter().map(Cell::value).collect();
                let Some((first_cell, rest)) = now.split_first() else {
                    return;
                };
                let edit = TableEdit::Add {
                    key: first_cell.clone(),
                    value: table.value(rest),
                };
                if let Err(why) = this.change(Change::Table {
                    key: key.clone(),
                    edit,
                }) {
                    error.set_label(&model::invalid_text(&why));
                    error.set_visible(true);
                    if let Some(first) = shown.borrow().first() {
                        first.widget().add_css_class("error");
                    }
                }
            })
        };
        // Only the Add button and Enter in the phrase finish a new row; a
        // choice or a check on the way must not add it half done.
        let nothing: Rc<dyn Fn()> = Rc::new(|| {});
        *shown.borrow_mut() = self.cells(table, &blank, key, "new", nothing);
        if let Some(Cell::Entry(first)) = shown.borrow().first() {
            first.connect_activate({
                let commit = Rc::clone(&commit);
                move |_| commit()
            });
        }
        add.connect_clicked({
            let commit = Rc::clone(&commit);
            move |_| commit()
        });
        add.set_halign(gtk::Align::End);
        add.set_hexpand(true);
        let end = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        end.append(&add);
        let widgets: Vec<gtk::Widget> = shown.borrow().iter().map(Cell::widget).collect();
        let top = grid.line(&widgets, end.upcast_ref());
        let line = gtk::Box::new(gtk::Orientation::Vertical, 4);
        line.set_margin_top(6);
        line.set_margin_bottom(6);
        line.set_margin_start(12);
        line.set_margin_end(12);
        line.append(&top);
        line.append(&error);
        let row = adw::PreferencesRow::new();
        row.set_activatable(false);
        row.set_child(Some(&line));
        let first = shown.borrow().first().map(Cell::widget);
        (row.upcast(), first)
    }
}

/// One cell of a table row, as the column's type draws it.
enum Cell {
    Entry(gtk::Entry),
    Pick(gtk::DropDown, Vec<String>),
    Check(gtk::CheckButton),
    Output(OutputCell),
}

impl Cell {
    fn widget(&self) -> gtk::Widget {
        match self {
            Cell::Entry(w) => w.clone().upcast(),
            Cell::Pick(w, _) => w.clone().upcast(),
            Cell::Check(w) => w.clone().upcast(),
            Cell::Output(o) => o.root.clone().upcast(),
        }
    }

    fn value(&self) -> String {
        match self {
            Cell::Entry(w) => w.text().to_string(),
            Cell::Pick(w, values) => usize::try_from(w.selected())
                .ok()
                .and_then(|i| values.get(i))
                .cloned()
                .unwrap_or_default(),
            Cell::Check(w) => w.is_active().to_string(),
            Cell::Output(o) => o.value(),
        }
    }
}

/// The columns of a table, shared by its header and each of its rows so
/// every cell of a column is as wide as the widest.
#[derive(Clone)]
struct Grid {
    columns: Vec<gtk::SizeGroup>,
    end: gtk::SizeGroup,
}

impl Grid {
    fn new(columns: usize) -> Self {
        let group = || gtk::SizeGroup::new(gtk::SizeGroupMode::Horizontal);
        Self {
            columns: (0..columns).map(|_| group()).collect(),
            end: group(),
        }
    }

    /// One line: `cells` in their columns, then `end`. A line puts all but
    /// the first cell below it when it is too narrow, as every line of the
    /// table does at the same width, so no phrase is cut short.
    fn line(&self, cells: &[gtk::Widget], end: &gtk::Widget) -> gtk::FlowBox {
        let line = gtk::FlowBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .homogeneous(false)
            .column_spacing(8)
            .row_spacing(2)
            .min_children_per_line(1)
            .max_children_per_line(2)
            .focusable(false)
            .build();
        let rest = gtk::Box::builder().spacing(8).hexpand(true).build();
        for (at, cell) in cells.iter().enumerate() {
            if let Some(group) = self.columns.get(at) {
                group.add_widget(cell);
            }
            if at == 0 {
                let first = gtk::FlowBoxChild::builder()
                    .child(cell)
                    .focusable(false)
                    .build();
                line.append(&first);
            } else {
                rest.append(cell);
            }
        }
        self.end.add_widget(end);
        end.set_halign(gtk::Align::End);
        rest.append(end);
        let rest = gtk::FlowBoxChild::builder()
            .child(&rest)
            .focusable(false)
            .hexpand(true)
            .build();
        line.append(&rest);
        line
    }
}

/// The cell of a column that holds what a command types: the text and
/// line breaks with its spacing in words until clicked, then a line of
/// text, a button for each line break and a switch for each thing it says
/// about its neighbours. A text that cannot be shown without changing is
/// edited as written.
struct OutputCell {
    root: gtk::Stack,
    entry: gtk::Entry,
    /// No space before, no space after, capital next; none for a text
    /// shown as written.
    switches: Vec<gtk::CheckButton>,
}

impl OutputCell {
    /// `changed` stores what Enter finishes, `left` what leaving the cell does.
    fn new(raw: &str, label: &str, name: &str, changed: Rc<dyn Fn()>, left: Rc<dyn Fn()>) -> Self {
        use myna_graphs::command_output as co;
        let readable = co::readable(raw);
        let (marks, body) = match &readable {
            Some(line) => co::split_marks(line),
            None => (co::Marks::default(), raw.to_owned()),
        };
        let entry = gtk::Entry::builder()
            .text(&body)
            .hexpand(true)
            .width_chars(8)
            .build();
        entry.set_widget_name(&format!("{name}-entry"));
        entry.update_property(&[gtk::accessible::Property::Label(label)]);
        let root = gtk::Stack::builder()
            .hhomogeneous(false)
            .vhomogeneous(false)
            .hexpand(true)
            .build();
        let view = gtk::Button::builder().halign(gtk::Align::Fill).build();
        view.add_css_class("flat");
        view.set_tooltip_text(Some(&gettextrs::gettext("Edit")));
        root.add_named(&view, Some("view"));
        let edit = gtk::Box::new(gtk::Orientation::Vertical, 4);
        edit.append(&entry);
        let mut switches = Vec::new();
        if readable.is_some() {
            let flags = Self::switches(name, marks, &mut switches);
            edit.append(&Self::inserts(&entry, &flags));
        }
        root.add_named(&edit, Some("edit"));
        let this = Self {
            root,
            entry,
            switches,
        };
        let show = {
            let (root, view, this) = (this.root.clone(), view.clone(), this.parts());
            let label = label.to_owned();
            Rc::new(move || {
                view.set_child(Some(&Self::chips(&this(), &label, &view)));
                root.set_visible_child_name("view");
            })
        };
        show();
        view.connect_clicked({
            let (root, entry) = (this.root.clone(), this.entry.clone());
            move |_| {
                root.set_visible_child_name("edit");
                entry.grab_focus_without_selecting();
            }
        });
        let leave = gtk::EventControllerFocus::new();
        leave.connect_leave({
            let (root, show) = (this.root.clone(), Rc::clone(&show));
            move |_| {
                if root.visible_child_name().as_deref() == Some("edit") {
                    left();
                    show();
                }
            }
        });
        edit.add_controller(leave);
        this.entry.connect_activate(move |_| {
            changed();
            show();
        });
        this
    }

    /// What the cell holds now, as its readable line and whether that is
    /// the data file's text as written.
    fn parts(&self) -> impl Fn() -> (String, bool) + use<> {
        let (entry, switches) = (self.entry.clone(), self.switches.clone());
        move || {
            let text = entry.text().to_string();
            if switches.is_empty() {
                return (text, true);
            }
            let on = |at: usize| switches.get(at).is_some_and(CheckButtonExt::is_active);
            let marks = myna_graphs::command_output::Marks {
                before: on(0),
                after: on(1),
                capital: on(2),
            };
            (myna_graphs::command_output::join_marks(marks, &text), false)
        }
    }

    /// What the cell holds as the data file writes it.
    fn value(&self) -> String {
        match self.parts()() {
            (text, true) => text,
            (line, false) => myna_graphs::command_output::from_readable(&line),
        }
    }

    /// The switches for what a command says about its neighbours, named
    /// `<name>-before`, `-after` and `-capital`.
    fn switches(
        name: &str,
        marks: myna_graphs::command_output::Marks,
        made: &mut Vec<gtk::CheckButton>,
    ) -> Vec<gtk::CheckButton> {
        use myna_graphs::command_output::Part;
        let each = [
            ("before", marks.before, Part::JoinPrevious),
            ("after", marks.after, Part::JoinNext),
            ("capital", marks.capital, Part::Capitalise),
        ];
        for (suffix, on, part) in each {
            let words = model::part_chip(&part).map(|(_, words)| words);
            let check = gtk::CheckButton::builder()
                .label(words.unwrap_or_default())
                .active(on)
                .focus_on_click(false)
                .build();
            check.set_widget_name(&format!("{name}-{suffix}"));
            made.push(check);
        }
        made.clone()
    }

    /// What is typed as the view shows it: the text and a chip for each
    /// line break, then the spacing in words.
    fn chips(line: &(String, bool), label: &str, owner: &gtk::Button) -> gtk::Widget {
        use myna_graphs::command_output as co;
        let (text, plain) = line;
        let flow = gtk::Box::builder()
            .spacing(4)
            .halign(gtk::Align::Start)
            .build();
        let column = gtk::Box::new(gtk::Orientation::Vertical, 2);
        column.set_halign(gtk::Align::Start);
        column.append(&flow);
        if text.is_empty() {
            let blank = gtk::Label::builder()
                .label(label)
                .xalign(0.0)
                .css_classes(["dim-label"])
                .build();
            flow.append(&blank);
            owner.update_property(&[gtk::accessible::Property::Label(label)]);
            return column.upcast();
        }
        let raw = if *plain {
            text.clone()
        } else {
            co::from_readable(text)
        };
        let (marks, body) = if *plain {
            (co::Marks::default(), text.clone())
        } else {
            co::split_marks(text)
        };
        let parts = if *plain {
            vec![co::Part::Text(body)]
        } else {
            co::parse_readable(&body)
        };
        for part in &parts {
            let widget = match model::part_chip(part) {
                None => {
                    let co::Part::Text(text) = part else { continue };
                    gtk::Label::builder()
                        .label(text)
                        .xalign(0.0)
                        .css_classes(["output-text"])
                        .build()
                }
                Some((glyph, name)) => {
                    let chip = gtk::Label::builder()
                        .label(glyph)
                        .css_classes(["output-chip"])
                        .tooltip_text(&name)
                        .build();
                    chip.update_property(&[gtk::accessible::Property::Label(&name)]);
                    chip
                }
            };
            flow.append(&widget);
        }
        let words = model::mark_words(marks);
        if !words.is_empty() {
            let note = gtk::Label::builder()
                .label(&words)
                .xalign(0.0)
                .wrap(true)
                .max_width_chars(30)
                .css_classes(["dim-label", "caption"])
                .build();
            column.append(&note);
        }
        let spoken = format!("{label}: {}", model::output_spoken(&raw));
        owner.update_property(&[gtk::accessible::Property::Label(&spoken)]);
        column.upcast()
    }

    /// The buttons that put a line break into the line being edited, and
    /// the switches for the spacing, wrapped to the column's width.
    fn inserts(entry: &gtk::Entry, switches: &[gtk::CheckButton]) -> gtk::Widget {
        use myna_graphs::command_output as co;
        let bar = gtk::FlowBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .column_spacing(8)
            .row_spacing(4)
            .min_children_per_line(1)
            .max_children_per_line(5)
            .homogeneous(false)
            .focusable(false)
            .build();
        for part in [co::Part::NewLine, co::Part::Paragraph] {
            let Some((glyph, name)) = model::part_chip(&part) else {
                continue;
            };
            let button = gtk::Button::builder()
                .label(format!("{glyph} {name}"))
                .focus_on_click(false)
                .build();
            button.add_css_class("output-chip");
            crate::processing_ui::name_button(&button, &name);
            let entry = entry.clone();
            button.connect_clicked(move |_| {
                let glyph = co::to_readable(std::slice::from_ref(&part));
                let mut at = entry.position();
                entry.insert_text(&glyph, &mut at);
                entry.set_position(at);
            });
            bar.append(
                &gtk::FlowBoxChild::builder()
                    .child(&button)
                    .focusable(false)
                    .build(),
            );
        }
        for check in switches {
            bar.append(
                &gtk::FlowBoxChild::builder()
                    .child(check)
                    .focusable(false)
                    .build(),
            );
        }
        let scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .propagate_natural_width(false)
            .child(&bar)
            .build();
        scroll.upcast()
    }
}

/// The name the focused widget `name` has once `change` is made: a table's
/// widgets are named after their row, which a new phrase renames.
fn renamed(name: String, change: &Change) -> String {
    let Change::Table {
        key,
        edit: TableEdit::Set { was, key: now, .. },
    } = change
    else {
        return name;
    };
    let prefix = |row: &str| format!("opt-{key}-{}-", row.replace(' ', "_"));
    match name.strip_prefix(&prefix(was)) {
        Some(cell) => format!("{}{cell}", prefix(now.trim())),
        None => name,
    }
}

/// Focus `widget` again after a redraw. A text field keeps its caret and
/// selection: focusing it anew would select all, and the next key would
/// replace what is there.
fn focus_again(widget: &gtk::Widget, selection: Option<(i32, i32)>) {
    let field =
        widget.is::<gtk::Entry>() || widget.is::<adw::EntryRow>() || widget.is::<adw::SpinRow>();
    match (field.then(|| first_text(widget)).flatten(), selection) {
        (Some(text), Some((start, end))) => {
            text.grab_focus_without_selecting();
            text.select_region(start, end);
        }
        _ => {
            grab(widget);
        }
    }
}

/// Focus `widget`, or what is inside it: a cell is a stack, which can
/// refuse the focus its visible button takes.
fn grab(widget: &gtk::Widget) -> bool {
    if widget.grab_focus() {
        return true;
    }
    let mut child = widget.first_child();
    while let Some(at) = child {
        if at.is_child_visible() && grab(&at) {
            return true;
        }
        child = at.next_sibling();
    }
    false
}

fn first_text(widget: &gtk::Widget) -> Option<gtk::Text> {
    if let Some(text) = widget.downcast_ref::<gtk::Text>() {
        return Some(text.clone());
    }
    let mut child = widget.first_child();
    while let Some(at) = child {
        if let Some(text) = first_text(&at) {
            return Some(text);
        }
        child = at.next_sibling();
    }
    None
}

/// The scroller a preferences page keeps its groups in.
fn scrolled(widget: &gtk::Widget) -> Option<gtk::ScrolledWindow> {
    if let Some(scrolled) = widget.downcast_ref::<gtk::ScrolledWindow>() {
        return Some(scrolled.clone());
    }
    let mut child = widget.first_child();
    while let Some(at) = child {
        if let Some(found) = scrolled(&at) {
            return Some(found);
        }
        child = at.next_sibling();
    }
    None
}

/// The key a row changes and how it builds the change.
fn set_closure(row: &Row) -> (String, impl Fn(String) -> Change + Clone + use<>) {
    let key = row.key.clone();
    let at = key.clone();
    (key, move |value| Change::Set {
        key: at.clone(),
        value,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::processing_ui::tests::{all, installed, pump, type_keys};
    use crate::secret_store::tests::Memory;
    use myna_graphs::graphs::{Graph, GraphStep, Graphs};
    use myna_graphs::text_wire::Served;

    const SAMPLE: &str = r#"[
      {"key":"on","type":"boolean","label":"On","default":true},
      {"key":"pick","type":"choice","label":"Pick","default":"b",
       "choices":[{"value":"a","label":"A"},{"value":"b","label":"B"}]},
      {"key":"some","type":"set","label":"Some","default":"x y",
       "choices":[{"value":"x","label":"X"},{"value":"y","label":"Y"},{"value":"z","label":"Z"}]},
      {"key":"name","type":"string","label":"Name","default":"gemma"},
      {"key":"say","type":"text","label":"Say"},
      {"key":"n","type":"number","label":"N","min":0.5,"max":30,"step":0.5,"unit":"s","default":4},
      {"key":"url","type":"url","label":"Server"},
      {"key":"key","type":"secret","label":"API key"},
      {"key":"cmds","type":"table","label":"Commands","rows_from":"data",
       "columns":[{"key":"say","label":"You say","required":true},{"key":"types","label":"Types"}],
       "rows":{"en":[{"group":"layout","cells":["new line","~\\n~"]},{"group":"quotes","cells":["end quote","~x"]}]}},
      {"key":"adv","type":"group","label":"Advanced","collapsed":true,"options":[
         {"key":"deep","type":"boolean","label":"Deep"}]}
    ]"#;

    /// A step's settings page over a made-up provider of every kind of
    /// option, pushed on the setups list.
    pub(crate) fn demo_page() -> (Rc<ProcessingUi>, adw::NavigationPage, Rc<StepSettings>) {
        let (ui, settings, _) = setup(&[]);
        (ui, settings.page.clone(), settings)
    }

    fn setup(params: &[(&str, &str)]) -> (Rc<ProcessingUi>, Rc<StepSettings>, Rc<Memory>) {
        setup_with(SAMPLE, params)
    }

    fn setup_with(
        sample: &str,
        params: &[(&str, &str)],
    ) -> (Rc<ProcessingUi>, Rc<StepSettings>, Rc<Memory>) {
        let mut step = GraphStep::new("text.demo");
        for (k, v) in params {
            step = step.with(k, v);
        }
        let graphs = Graphs {
            graphs: vec![Graph::new(
                "g",
                "Mine",
                vec![step, GraphStep::new("text.plain")],
            )],
            active: Some("g".into()),
        };
        let (ui, _page) = installed(&graphs);
        let task = |task: &str, options: &str| Task {
            task: task.into(),
            label: task.into(),
            description: "Demo.".into(),
            options: serde_json::from_str(options).unwrap(),
            ..Default::default()
        };
        *ui.served.borrow_mut() = vec![Served {
            snap: "myna-text".into(),
            models: Vec::new(),
            tasks: vec![task("text.demo", sample), task("text.plain", "[]")],
        }];
        let secrets = Rc::new(Memory::default());
        let secrets_dyn = Rc::clone(&secrets);
        let page = open_with(&ui, "g", 0, secrets_dyn).expect("a page");
        (ui, page, secrets)
    }

    fn named(page: &StepSettings, name: &str) -> gtk::Widget {
        let mut widgets = Vec::new();
        all(page.content.upcast_ref(), &mut widgets);
        widgets
            .into_iter()
            .find(|w| w.widget_name() == name)
            .unwrap_or_else(|| panic!("no widget {name}"))
    }

    fn stored(ui: &ProcessingUi) -> BTreeMap<String, String> {
        ui.processing().graph("g").unwrap().steps[0].params.clone()
    }

    #[test]
    fn the_page_keeps_working_when_the_caller_lets_go_of_it() {
        crate::ui::on_gtk_thread(|| {
            let (ui, page, _) = setup(&[]);
            let content = page.content.clone();
            drop(page);
            let mut widgets = Vec::new();
            all(content.upcast_ref(), &mut widgets);
            let on = widgets
                .into_iter()
                .find(|w| w.widget_name() == "opt-on")
                .unwrap()
                .downcast::<adw::SwitchRow>()
                .unwrap();
            on.set_active(false);
            assert_eq!(stored(&ui)["on"], "false");
        });
    }

    #[test]
    fn a_sample_schema_of_every_type_is_drawn_as_its_row() {
        crate::ui::on_gtk_thread(|| {
            let (_ui, page, _) = setup(&[]);
            assert!(named(&page, "opt-on").is::<adw::SwitchRow>());
            assert!(named(&page, "opt-pick").is::<adw::ComboRow>());
            assert!(named(&page, "opt-some").is::<adw::ExpanderRow>());
            assert!(named(&page, "opt-name").is::<adw::EntryRow>());
            assert!(named(&page, "opt-say").is::<adw::PreferencesRow>());
            assert!(named(&page, "opt-n").is::<adw::SpinRow>());
            assert!(named(&page, "opt-url").is::<adw::EntryRow>());
            assert!(named(&page, "opt-key").is::<adw::PasswordEntryRow>());
            assert!(named(&page, "opt-cmds").is::<adw::ExpanderRow>());
            assert!(named(&page, "opt-adv").is::<adw::ExpanderRow>());
            assert!(
                !named(&page, "opt-adv")
                    .downcast::<adw::ExpanderRow>()
                    .unwrap()
                    .is_expanded()
            );
            assert!(named(&page, "opt-cmds-new_line-say").is::<gtk::Entry>());
            assert!(named(&page, "opt-some-z").is::<adw::SwitchRow>());
            assert!(page.search_group.is_visible(), "ten settings: a search");
            assert!(
                !named(&page, "opt-reset-all").is_sensitive(),
                "nothing to reset yet"
            );
        });
    }

    #[test]
    fn a_switch_applies_at_once_shows_changed_and_its_reset_puts_it_back() {
        crate::ui::on_gtk_thread(|| {
            let (ui, page, _) = setup(&[("to", "fr")]);
            let switch = named(&page, "opt-on").downcast::<adw::SwitchRow>().unwrap();
            switch.set_active(false);
            assert_eq!(stored(&ui)["on"], "false");
            assert_eq!(stored(&ui)["to"], "fr", "the step's own param stays");
            let reset = named(&page, "opt-on-reset");
            let name = reset.clone().downcast::<gtk::Button>().unwrap();
            assert!(name.tooltip_text().is_some());
            assert!(named(&page, "opt-reset-all").is_sensitive());
            name.emit_clicked();
            assert!(!stored(&ui).contains_key("on"));
        });
    }

    #[test]
    fn a_rejected_value_is_marked_and_never_stored() {
        crate::ui::on_gtk_thread(|| {
            let (ui, page, _) = setup(&[]);
            let url = named(&page, "opt-url").downcast::<adw::EntryRow>().unwrap();
            url.set_text("not a url");
            url.emit_by_name::<()>("apply", &[]);
            assert!(!stored(&ui).contains_key("url"));
            assert!(url.has_css_class("error"));
            url.set_text("https://example.com");
            url.emit_by_name::<()>("apply", &[]);
            assert_eq!(stored(&ui)["url"], "https://example.com");
        });
    }

    #[test]
    fn a_set_member_toggles_without_disturbing_the_others() {
        crate::ui::on_gtk_thread(|| {
            let (ui, page, _) = setup(&[]);
            let z = named(&page, "opt-some-z")
                .downcast::<adw::SwitchRow>()
                .unwrap();
            z.set_active(true);
            assert_eq!(stored(&ui)["some"], "x y z");
            let x = named(&page, "opt-some-x")
                .downcast::<adw::SwitchRow>()
                .unwrap();
            x.set_active(false);
            assert_eq!(stored(&ui)["some"], "y z");
        });
    }

    #[test]
    fn a_table_row_edits_in_place_and_stores_only_the_difference() {
        crate::ui::on_gtk_thread(|| {
            let (ui, page, _) = setup(&[]);
            let types = named(&page, "opt-cmds-new_line-types")
                .downcast::<gtk::Entry>()
                .unwrap();
            types.set_text("~\\n\\n~");
            types.emit_activate();
            assert_eq!(stored(&ui)["cmds.en"], "[layout]\nnew line = ~\\n\\n~\n");
            named(&page, "opt-cmds-end_quote-delete")
                .downcast::<gtk::Button>()
                .unwrap()
                .emit_clicked();
            assert!(stored(&ui)["cmds.en"].starts_with("-end quote\n"));
            named(&page, "opt-cmds-end_quote-restore")
                .downcast::<gtk::Button>()
                .unwrap()
                .emit_clicked();
            assert_eq!(stored(&ui)["cmds.en"], "[layout]\nnew line = ~\\n\\n~\n");
            named(&page, "opt-cmds-new_line-reset")
                .downcast::<gtk::Button>()
                .unwrap()
                .emit_clicked();
            assert!(
                !stored(&ui).contains_key("cmds.en"),
                "nothing differs, nothing stored"
            );
        });
    }

    const COMMANDS: &str = r#"[
      {"key":"cmds","type":"table","label":"Commands","add_label":"Add Command",
       "columns":[{"key":"say","label":"You say","required":true},
                  {"key":"types","label":"Myna types","format":"command_output"}]}
    ]"#;

    fn labels_under(widget: &gtk::Widget) -> Vec<String> {
        let mut all_widgets = Vec::new();
        all(widget, &mut all_widgets);
        all_widgets
            .iter()
            .filter_map(|w| {
                w.downcast_ref::<gtk::Label>()
                    .map(|l| l.label().to_string())
            })
            .collect()
    }

    #[test]
    fn a_command_output_says_its_spacing_in_words_and_edits_it_with_switches() {
        crate::ui::on_gtk_thread(|| {
            let (ui, page, _) = setup_with(
                COMMANDS,
                &[("cmds", "a = ~\\n~^\nb = \\u0041\nc = \u{201c}~\n")],
            );
            let shown = labels_under(&named(&page, "opt-cmds-a-types"));
            assert!(shown.contains(&"\u{23ce}".to_string()), "{shown:?}");
            assert!(
                shown.contains(
                    &"No space before \u{b7} No space after \u{b7} Capitalise next word"
                        .to_string()
                ),
                "spacing in words: {shown:?}"
            );
            assert!(
                !shown
                    .iter()
                    .any(|t| t.contains('\\') || t.contains('\u{21e0}') || t.contains('\u{21e2}')),
                "no escape or arrow in view: {shown:?}"
            );
            let quote = labels_under(&named(&page, "opt-cmds-c-types"));
            assert!(
                quote.contains(&"\u{201c}".to_string())
                    && quote.contains(&"No space after".to_string()),
                "{quote:?}"
            );
            let entry = named(&page, "opt-cmds-a-types-entry")
                .downcast::<gtk::Entry>()
                .unwrap();
            assert_eq!(entry.text(), "\u{23ce}", "marks are switches, not glyphs");
            let switch = |name: &str| {
                named(&page, &format!("opt-cmds-a-types-{name}"))
                    .downcast::<gtk::CheckButton>()
                    .unwrap()
            };
            assert!(switch("before").is_active() && switch("after").is_active());
            assert!(switch("capital").is_active());
            assert_eq!(switch("capital").label().unwrap(), "Capitalise next word");
            switch("capital").set_active(false);
            entry.set_text("\u{b6}");
            entry.emit_activate();
            assert_eq!(
                stored(&ui)["cmds"],
                "a = ~\\n\\n~\nb = \\u0041\nc = \u{201c}~\n"
            );
            let plain = named(&page, "opt-cmds-b-types-entry")
                .downcast::<gtk::Entry>()
                .unwrap();
            assert_eq!(
                plain.text(),
                "\\u0041",
                "a text that would change is shown as written"
            );
            assert!(
                named(&page, "opt-cmds-b-types")
                    .downcast_ref::<gtk::Stack>()
                    .is_some()
                    && !all_named(&page, "opt-cmds-b-types-before"),
                "no switches beside a text shown as written"
            );
        });
    }

    fn all_named(page: &StepSettings, name: &str) -> bool {
        let mut widgets = Vec::new();
        all(page.content.upcast_ref(), &mut widgets);
        widgets.iter().any(|w| w.widget_name() == name)
    }

    #[test]
    fn a_table_has_column_headers_its_own_add_label_and_a_filter_only_past_eight_rows() {
        crate::ui::on_gtk_thread(|| {
            let (_, page, _) = setup_with(COMMANDS, &[]);
            let mut all_widgets = Vec::new();
            all(page.content.upcast_ref(), &mut all_widgets);
            let labels = labels_under(page.content.upcast_ref());
            assert!(
                labels.contains(&"You say".to_string()),
                "header: {labels:?}"
            );
            assert!(labels.contains(&"Myna types".to_string()));
            assert!(
                all_widgets.iter().all(|w| !w.is::<gtk::SearchEntry>()
                    || w.widget_name() == "opt-search"
                    || !w.is_ancestor(&named(&page, "opt-cmds"))),
                "no table filter for an empty table"
            );
            let add = named(&page, "opt-cmds-add");
            assert_eq!(
                add.downcast_ref::<adw::ActionRow>().unwrap().title(),
                "Add Command"
            );
            let many = (0..9).fold(String::new(), |mut out, i| {
                use std::fmt::Write as _;
                writeln!(out, "w{i} = x").unwrap();
                out
            });
            let (_, many_page, _) = setup_with(COMMANDS, &[("cmds", &many)]);
            let mut found = Vec::new();
            all(many_page.content.upcast_ref(), &mut found);
            assert!(
                found
                    .iter()
                    .any(|w| w.is::<gtk::SearchEntry>()
                        && w.is_ancestor(&named(&many_page, "opt-cmds"))),
                "nine rows get a filter"
            );
        });
    }

    const GROUPED: &str = r#"[
      {"key":"groups","type":"set","label":"Listen for","default":"layout",
       "choices":[{"value":"layout","label":"New lines"},{"value":"quotes","label":"Quotes"}]},
      {"key":"cmds","type":"table","label":"Commands","rows_from":"data","group_by":"groups",
       "columns":[{"key":"say","label":"You say"},{"key":"types","label":"Types"}],
       "rows":{"en":[
         {"group":"layout","cells":["new line","~\\n~"]},
         {"group":"quotes","cells":["open quote","“~"]},
         {"group":"quotes","cells":["end quote","~”"]}]}}
    ]"#;

    fn heading(page: &StepSettings, group: &str) -> adw::PreferencesRow {
        named(page, &format!("opt-cmds-group-{group}"))
            .downcast::<adw::PreferencesRow>()
            .unwrap()
    }

    #[test]
    fn rows_sit_under_their_group_and_a_group_not_listened_for_says_off() {
        crate::ui::on_gtk_thread(|| {
            let (_ui, page, _) = setup_with(GROUPED, &[]);
            assert_eq!(heading(&page, "layout").title(), "New lines");
            assert_eq!(heading(&page, "quotes").title(), "Quotes, Off");
            let labels = labels_under(heading(&page, "quotes").upcast_ref());
            assert_eq!(labels, ["Quotes", "Off"]);
            let line = |say: &str| named(&page, &format!("opt-cmds-{}-say", say.replace(' ', "_")));
            let rows = |w: &gtk::Widget| w.ancestor(adw::PreferencesRow::static_type()).unwrap();
            assert!(rows(&line("open quote")).opacity() < 1.0);
            assert_eq!(rows(&line("new line")).opacity(), 1.0);
            page.change(Change::Set {
                key: "groups".into(),
                value: "layout quotes".into(),
            })
            .unwrap();
            assert_eq!(heading(&page, "quotes").title(), "Quotes");
            let line = named(&page, "opt-cmds-open_quote-say");
            let row = line.ancestor(adw::PreferencesRow::static_type()).unwrap();
            assert_eq!(row.opacity(), 1.0);
        });
    }

    #[test]
    fn a_new_row_is_added_and_a_duplicate_is_flagged_as_typed() {
        crate::ui::on_gtk_thread(|| {
            let (ui, page, _) = setup(&[]);
            named(&page, "opt-cmds-add")
                .downcast::<adw::ActionRow>()
                .unwrap()
                .emit_by_name::<()>("activated", &[]);
            let say = named(&page, "opt-cmds-new-say")
                .downcast::<gtk::Entry>()
                .unwrap();
            let types = named(&page, "opt-cmds-new-types")
                .downcast::<gtk::Entry>()
                .unwrap();
            say.set_text("New line");
            types.set_text("x");
            named(&page, "opt-cmds-new-add")
                .downcast::<gtk::Button>()
                .unwrap()
                .emit_clicked();
            assert!(!stored(&ui).contains_key("cmds.en"));
            assert!(say.has_css_class("error"));
            say.set_text("smiley");
            types.set_text("🙂");
            named(&page, "opt-cmds-new-add")
                .downcast::<gtk::Button>()
                .unwrap()
                .emit_clicked();
            assert_eq!(stored(&ui)["cmds.en"], "smiley = 🙂\n");
            assert!(named(&page, "opt-cmds-smiley-say").is::<gtk::Entry>());
        });
    }

    /// `page` on screen, so its widgets can hold focus.
    fn shown(ui: &Rc<ProcessingUi>, page: &StepSettings) -> gtk::Window {
        let nav = ui.nav();
        let window = gtk::Window::builder()
            .child(&nav)
            .default_width(800)
            .default_height(900)
            .build();
        window.present();
        pump(500);
        assert_eq!(nav.visible_page().as_ref(), Some(&page.page));
        window
    }

    /// Focus field `name` with the caret at its end, as a click there does.
    fn click_into(page: &StepSettings, name: &str) {
        let mut inside = vec![named(page, name)];
        all(&named(page, name), &mut inside);
        let field = inside
            .into_iter()
            .find_map(|w| w.downcast::<gtk::Text>().ok())
            .expect("a text field");
        assert!(field.grab_focus_without_selecting(), "{name} takes focus");
        field.set_position(-1);
        pump(100);
    }

    /// The text field of `name` as the page draws it now.
    fn text_of(page: &StepSettings, name: &str) -> String {
        named(page, name)
            .downcast::<gtk::Editable>()
            .unwrap()
            .text()
            .into()
    }

    #[test]
    fn typing_goes_into_a_new_command_row_at_once() {
        crate::ui::on_gtk_thread(|| {
            let (ui, page, _) = setup(&[]);
            let window = shown(&ui, &page);
            named(&page, "opt-cmds-add")
                .downcast::<adw::ActionRow>()
                .unwrap()
                .emit_by_name::<()>("activated", &[]);
            pump(200);
            type_keys(&window, "smiley");
            assert_eq!(text_of(&page, "opt-cmds-new-say"), "smiley");
            window.destroy();
        });
    }

    #[test]
    fn tab_after_renaming_a_phrase_keeps_typing_in_the_row() {
        crate::ui::on_gtk_thread(|| {
            let (ui, page, _) = setup(&[("cmds.en", "smiley = x\n")]);
            let window = shown(&ui, &page);
            click_into(&page, "opt-cmds-smiley-say");
            type_keys(&window, "s");
            window.child_focus(gtk::DirectionType::TabForward);
            pump(200);
            // Tab selects the next field's text, so this replaces it.
            type_keys(&window, "yz");
            assert_eq!(text_of(&page, "opt-cmds-smileys-types"), "yz");
            window.destroy();
        });
    }

    /// The shipped commands table, whose second column is not a plain entry.
    #[test]
    fn tab_after_renaming_a_command_stays_on_its_row() {
        crate::ui::on_gtk_thread(|| {
            let sample = SAMPLE.replace(
                r#""label":"Types"}"#,
                r#""label":"Types","command_output":true}"#,
            );
            let (ui, page, _) = setup_with(&sample, &[("cmds.en", "smiley = x\n")]);
            let window = shown(&ui, &page);
            click_into(&page, "opt-cmds-smiley-say");
            type_keys(&window, "s");
            window.child_focus(gtk::DirectionType::TabForward);
            pump(200);
            // Long enough for GTK to move focus off a widget that is gone.
            pump(1000);
            let cell = named(&page, "opt-cmds-smileys-types");
            let focus = GtkWindowExt::focus(&window).expect("focus");
            assert!(focus.is_ancestor(&cell), "focus is on {focus:?}");
            window.destroy();
        });
    }

    #[test]
    fn a_redraw_stays_scrolled_where_it_was() {
        crate::ui::on_gtk_thread(|| {
            let (ui, page, _) = setup(&[]);
            let window = shown(&ui, &page);
            window.set_default_size(800, 300);
            pump(300);
            let scroll = scrolled(page.content.upcast_ref()).expect("a scrolled page");
            scroll.vadjustment().set_value(200.0);
            click_into(&page, "opt-url");
            let before = scroll.vadjustment().value();
            assert!(before > 0.0);
            page.change(Change::Set {
                key: "on".into(),
                value: "false".into(),
            })
            .unwrap();
            pump(500);
            assert_eq!(scroll.vadjustment().value(), before);
            window.destroy();
        });
    }

    #[test]
    fn applying_a_text_setting_keeps_the_caret_in_it() {
        crate::ui::on_gtk_thread(|| {
            let (ui, page, _) = setup(&[]);
            let window = shown(&ui, &page);
            click_into(&page, "opt-name");
            type_keys(&window, "1");
            // Enter.
            GtkWindowExt::focus(&window)
                .unwrap()
                .emit_by_name::<()>("activate", &[]);
            pump(200);
            assert_eq!(stored(&ui)["name"], "gemma1");
            type_keys(&window, "2");
            assert_eq!(text_of(&page, "opt-name"), "gemma12");
            window.destroy();
        });
    }

    #[test]
    fn stepping_a_number_keeps_focus_in_it() {
        crate::ui::on_gtk_thread(|| {
            let (ui, page, _) = setup(&[]);
            let window = shown(&ui, &page);
            click_into(&page, "opt-n");
            named(&page, "opt-n")
                .downcast::<adw::SpinRow>()
                .unwrap()
                .set_value(5.0);
            pump(200);
            assert_eq!(stored(&ui)["n"], "5.0");
            assert_eq!(page.focus_name().as_deref(), Some("opt-n"));
            window.destroy();
        });
    }

    #[test]
    fn a_secret_goes_to_the_keyring_and_never_to_the_graph() {
        crate::ui::on_gtk_thread(|| {
            let (ui, page, keyring) = setup(&[]);
            let entry = named(&page, "opt-key")
                .downcast::<adw::PasswordEntryRow>()
                .unwrap();
            entry.set_text("s3cret");
            entry.emit_by_name::<()>("apply", &[]);
            assert_eq!(keyring.0.borrow().len(), 1);
            assert_eq!(keyring.0.borrow()[0].0.key, "key");
            let graph = serde_json::to_string(&ui.processing().graph("g").unwrap().steps).unwrap();
            assert!(!graph.contains("s3cret"));
            assert!(
                named(&page, "opt-key-reset").is::<gtk::Button>(),
                "set, so it can be reset"
            );
            named(&page, "opt-key-reset")
                .downcast::<gtk::Button>()
                .unwrap()
                .emit_clicked();
            assert!(keyring.0.borrow().is_empty());
        });
    }

    #[test]
    fn reset_all_puts_every_setting_back_and_leaves_the_steps_own() {
        crate::ui::on_gtk_thread(|| {
            let (ui, page, _) = setup(&[("on", "false"), ("n", "9"), ("to", "fr")]);
            named(&page, "opt-reset-all")
                .downcast::<gtk::Button>()
                .unwrap()
                .emit_clicked();
            assert_eq!(
                stored(&ui),
                BTreeMap::from([("to".to_owned(), "fr".to_owned())])
            );
        });
    }

    #[test]
    fn the_editor_offers_a_steps_settings_only_when_it_has_some() {
        crate::ui::on_gtk_thread(|| {
            let (ui, page, _) = setup(&[]);
            drop(page);
            crate::graph_editor_ui::open(&ui, "g");
            let (button, none) = {
                let editor = ui.editor().unwrap();
                let page = &editor.page;
                let mut widgets = Vec::new();
                all(page.upcast_ref(), &mut widgets);
                let find = |name: &str| widgets.iter().find(|w| w.widget_name() == name).cloned();
                (find("step-0-settings"), find("step-1-settings"))
            };
            let button = button.expect("a Settings button");
            assert!(none.is_none(), "a step without options has none");
            button.downcast::<gtk::Button>().unwrap().emit_clicked();
            let visible = ui.nav().visible_page().unwrap();
            assert_eq!(visible.title(), "text.demo");
        });
    }

    const TIDY: &str = r#"[
      {"key":"model","type":"choice","label":"Model","choices_from":"models","plugins":"task",
       "choices":[{"value":"m1","label":"Model one"},{"value":"m2","label":"Model two"}]},
      {"key":"remove","type":"table","label":"Remove these","columns":[
        {"key":"pattern","label":"Remove","required":true,"validate":{"regex_when":"regex","message":"Not valid"}},
        {"key":"where","label":"Where","type":"choice","default":"anywhere",
         "choices":[{"value":"anywhere","label":"Anywhere"},{"value":"end","label":"At the end"}]},
        {"key":"regex","label":"Regular expression","type":"boolean","default":false}]}]"#;

    fn tidy(params: &[(&str, &str)]) -> (Rc<ProcessingUi>, Rc<StepSettings>) {
        let mut step = GraphStep::new("text.demo");
        for (k, v) in params {
            step = step.with(k, v);
        }
        let graphs = Graphs {
            graphs: vec![Graph::new("g", "Mine", vec![step])],
            active: Some("g".into()),
        };
        let (ui, _page) = installed(&graphs);
        let task = Task {
            task: "text.demo".into(),
            label: "Tidy".into(),
            description: "Demo.".into(),
            options: serde_json::from_str(TIDY).unwrap(),
            ..Default::default()
        };
        *ui.served.borrow_mut() = vec![Served {
            snap: "myna-text".into(),
            models: Vec::new(),
            tasks: vec![task],
        }];
        let page = open_with(&ui, "g", 0, Rc::new(Memory::default())).expect("a page");
        (ui, page)
    }

    #[test]
    fn a_removal_is_added_with_its_place_and_a_bad_regular_expression_is_flagged_in_its_row() {
        crate::ui::on_gtk_thread(|| {
            let (ui, page) = tidy(&[]);
            assert!(named(&page, "opt-model").is::<adw::ComboRow>());
            assert!(named(&page, "opt-manage-plugins").is::<gtk::Button>());
            named(&page, "opt-remove-add")
                .downcast::<adw::ActionRow>()
                .unwrap()
                .emit_by_name::<()>("activated", &[]);
            let say = named(&page, "opt-remove-new-pattern")
                .downcast::<gtk::Entry>()
                .unwrap();
            let place = named(&page, "opt-remove-new-where")
                .downcast::<gtk::DropDown>()
                .unwrap();
            let regex = named(&page, "opt-remove-new-regex")
                .downcast::<gtk::CheckButton>()
                .unwrap();
            say.set_text("(oops");
            regex.set_active(true);
            named(&page, "opt-remove-new-add")
                .downcast::<gtk::Button>()
                .unwrap()
                .emit_clicked();
            assert!(!stored(&ui).contains_key("remove"));
            assert!(say.has_css_class("error"));
            regex.set_active(false);
            say.set_text("Yeah.");
            place.set_selected(1);
            named(&page, "opt-remove-new-add")
                .downcast::<gtk::Button>()
                .unwrap()
                .emit_clicked();
            assert_eq!(stored(&ui)["remove"], "Yeah. = end\n");
            let shown = named(&page, "opt-remove-Yeah.-where")
                .downcast::<gtk::DropDown>()
                .unwrap();
            assert_eq!(shown.selected(), 1);
            shown.set_selected(0);
            assert_eq!(stored(&ui)["remove"], "Yeah. = \n");
        });
    }

    #[test]
    fn choosing_another_model_stores_it_and_the_first_is_no_change() {
        crate::ui::on_gtk_thread(|| {
            let (ui, page) = tidy(&[]);
            let combo = named(&page, "opt-model")
                .downcast::<adw::ComboRow>()
                .unwrap();
            combo.set_selected(1);
            assert_eq!(stored(&ui)["model"], "m2");
            let combo = named(&page, "opt-model")
                .downcast::<adw::ComboRow>()
                .unwrap();
            combo.set_selected(0);
            assert!(!stored(&ui).contains_key("model"));
        });
    }
}
