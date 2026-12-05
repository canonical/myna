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

use myna_core::step_options::{Invalid, Kind};
use myna_core::table_diff::State;
use myna_core::text_wire::Task;

use crate::graph_edit::Edit;
use crate::processing_ui::ProcessingUi;
use crate::step_options::{
    self as model, Body, Change, GroupView, Row, SecretId, SecretStore, TableBody, TableEdit,
    TableRowView,
};

pub struct StepSettings {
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
pub fn open(ui: &Rc<ProcessingUi>, id: &str, index: usize) {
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
    let kept = RefCell::new(Some(this.clone()));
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
            let _ = ui;
        }
    }

    /// Make `change`, store it and redraw. Refused with why when a value is
    /// not accepted; nothing is stored then.
    pub(crate) fn change(self: &Rc<Self>, change: Change) -> Result<(), Invalid> {
        let before = self.params();
        let applied = model::apply(&self.task, &self.language(), &before, change.clone())?;
        if matches!(change, Change::Reset { .. } | Change::ResetAll) {
            self.clear_secrets(&change);
        }
        self.store(applied.values);
        self.rebuild(self.focus_name());
        if !applied.said.is_empty() {
            self.toast(&applied.said, applied.undo.then_some(before));
        }
        Ok(())
    }

    fn clear_secrets(&self, change: &Change) {
        let keys = match change {
            Change::Reset { key } => vec![key.clone()],
            _ => model::secret_keys(&self.task),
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

    fn focus_name(&self) -> Option<String> {
        let root = self.page.root()?;
        let focused = gtk::prelude::RootExt::focus(&root)?;
        let name = focused.widget_name().to_string();
        name.starts_with("opt-").then_some(name)
    }

    /// Redraw from what is stored, then give focus back.
    fn rebuild(self: &Rc<Self>, focus: Option<String>) {
        let page = self.view();
        for group in self.groups.borrow_mut().drain(..) {
            self.content.remove(&group);
        }
        let head = adw::PreferencesGroup::new();
        let mut description = crate::markup::escape_markup(&page.description);
        if let Some((before, after)) = &page.example {
            description.push_str(&format!(
                "\n\u{201c}{}\u{201d} \u{2192} {}",
                crate::markup::escape_markup(&before.replace('\n', " \u{23ce} ")),
                crate::markup::escape_markup(&after.replace('\n', " \u{23ce} ")),
            ));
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
                    let _ = this.change(Change::ResetAll);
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
            widget.grab_focus();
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
                        let _ = this.change(Change::Reset { key: key.clone() });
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
                                let _ = this.change(change.1(value.to_owned()));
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
                combo.set_selected(u32::try_from(*selected).unwrap_or_default());
                combo.add_suffix(&self.marks(row));
                if row.plugins {
                    combo.add_suffix(&self.plugins_button());
                }
                let values: Vec<String> = choices.iter().map(|(v, _)| v.clone()).collect();
                combo.connect_selected_notify({
                    let (this, selected) = (Rc::downgrade(self), *selected);
                    let change = set_closure(row);
                    move |combo| {
                        let at = combo.selected() as usize;
                        if at != selected {
                            if let (Some(this), Some(value)) = (this.upgrade(), values.get(at)) {
                                let _ = this.change(change.1(value.clone()));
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
                            let text = format!("{:.*}", digits as usize, spin.value());
                            let _ = this.change(change.1(text));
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
        let spec = myna_core::step_options::find(options, key);
        let default = spec.map(|s| s.default_value()).unwrap_or_default();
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
                    if now[at].1 == switch.is_active() {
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
                        let _ = this.change(change);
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
            self.rejected_label(&body, error);
        }
        body.set_margin_top(10);
        body.set_margin_bottom(10);
        body.set_margin_start(12);
        body.set_margin_end(12);
        let focus = gtk::EventControllerFocus::new();
        let (this, change, was) = (Rc::downgrade(self), set_closure(row), text.to_owned());
        focus.connect_leave({
            let view = view.clone();
            move |_| {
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
        view.add_controller(focus);
        let list_row = adw::PreferencesRow::new();
        list_row.set_child(Some(&body));
        list_row.set_title(&row.title);
        list_row.upcast()
    }

    fn rejected_label(&self, body: &gtk::Box, text: &str) {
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
                let (shown, heads) = (shown.clone(), heads.clone());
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
                let draft = this.draft_line(&key, &table, &grid);
                expander.add_row(&draft);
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
    fn cells(
        &self,
        table: &TableBody,
        cells: &[String],
        key: &str,
        slug: &str,
        changed: Rc<dyn Fn()>,
    ) -> Vec<Cell> {
        let mut made = Vec::new();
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
                        let changed = changed.clone();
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
                        let changed = changed.clone();
                        move |_| changed()
                    });
                    Cell::Check(check)
                }
                _ if column.command_output => {
                    Cell::Output(OutputCell::new(&text, &column.label, changed.clone()))
                }
                _ => {
                    let entry = gtk::Entry::builder()
                        .text(&text)
                        .width_chars(6)
                        .hexpand(at == 0)
                        .build();
                    entry.set_placeholder_text(Some(&column.label));
                    entry.connect_activate({
                        let changed = changed.clone();
                        move |_| changed()
                    });
                    let focus = gtk::EventControllerFocus::new();
                    focus.connect_leave({
                        let changed = changed.clone();
                        move |_| changed()
                    });
                    entry.add_controller(focus);
                    Cell::Entry(entry)
                }
            };
            let widget = cell.widget();
            widget.set_widget_name(&name);
            if let Cell::Output(output) = &cell {
                output.entry.set_widget_name(&format!("{name}-entry"));
            }
            widget.update_property(&[gtk::accessible::Property::Label(&column.label)]);
            made.push(cell);
        }
        made
    }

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
                        let _ = this.change(Change::Table {
                            key: key.clone(),
                            edit,
                        });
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
            let (shown, error) = (shown.clone(), error.clone());
            Rc::new(move || {
                let Some(this) = this.upgrade() else { return };
                let now: Vec<String> = shown.borrow().iter().map(Cell::value).collect();
                if now == was.cells {
                    return;
                }
                let edit = TableEdit::Set {
                    was: was.key.clone(),
                    key: now[0].clone(),
                    value: table.value(&now[1..]),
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
            let first = gtk::Box::new(gtk::Orientation::Vertical, 2);
            first.set_hexpand(true);
            first.append(&widgets[0]);
            first.append(&mark);
            widgets[0] = first.upcast();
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
                        let _ = this.change(Change::Table {
                            key: key.clone(),
                            edit: edit.clone(),
                        });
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
    fn draft_line(self: &Rc<Self>, key: &str, table: &TableBody, grid: &Grid) -> gtk::Widget {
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
            let (shown, error) = (shown.clone(), error.clone());
            Rc::new(move || {
                let Some(this) = this.upgrade() else { return };
                let now: Vec<String> = shown.borrow().iter().map(Cell::value).collect();
                let edit = TableEdit::Add {
                    key: now[0].clone(),
                    value: table.value(&now[1..]),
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
                let commit = commit.clone();
                move |_| commit()
            });
        }
        add.connect_clicked({
            let commit = commit.clone();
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
        if let Some(first) = shown.borrow().first() {
            first.widget().grab_focus();
        }
        row.upcast()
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
            Cell::Pick(w, values) => values
                .get(w.selected() as usize)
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

    /// One line: `cells` in their columns, then `end`.
    fn line(&self, cells: &[gtk::Widget], end: &gtk::Widget) -> gtk::Box {
        let line = gtk::Box::builder().spacing(8).build();
        for (at, cell) in cells.iter().enumerate() {
            if let Some(group) = self.columns.get(at) {
                group.add_widget(cell);
            }
            line.append(cell);
        }
        self.end.add_widget(end);
        line.append(end);
        line
    }
}

/// The cell of a column that holds what a command types: its parts as
/// chips until clicked, then a line of text with a chip to insert each.
/// A text that cannot be shown as parts without changing is edited as
/// written.
struct OutputCell {
    root: gtk::Stack,
    entry: gtk::Entry,
    /// Whether the entry holds the data file's text, not the readable one.
    plain: bool,
}

impl OutputCell {
    fn new(raw: &str, label: &str, changed: Rc<dyn Fn()>) -> Self {
        use myna_core::command_output as co;
        let readable = co::readable(raw);
        let plain = readable.is_none();
        let entry = gtk::Entry::builder()
            .text(readable.as_deref().unwrap_or(raw))
            .hexpand(true)
            .width_chars(8)
            .build();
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
        if !plain {
            // The chips wrap to the column's width; they never widen it.
            let inserts = gtk::ScrolledWindow::builder()
                .hscrollbar_policy(gtk::PolicyType::Never)
                .vscrollbar_policy(gtk::PolicyType::Never)
                .propagate_natural_height(true)
                .propagate_natural_width(false)
                .child(&Self::inserts(&entry))
                .build();
            edit.append(&inserts);
        }
        root.add_named(&edit, Some("edit"));
        let this = Self { root, entry, plain };
        let show = {
            let (root, view, entry) = (this.root.clone(), view.clone(), this.entry.clone());
            let label = label.to_owned();
            Rc::new(move || {
                view.set_child(Some(&Self::chips(&entry.text(), plain, &label, &view)));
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
            let (root, show, changed) = (this.root.clone(), show.clone(), changed.clone());
            move |_| {
                if root.visible_child_name().as_deref() == Some("edit") {
                    changed();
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

    /// What the cell holds as the data file writes it.
    fn value(&self) -> String {
        let text = self.entry.text().to_string();
        if self.plain {
            text
        } else {
            myna_core::command_output::from_readable(&text)
        }
    }

    /// A chip for each part that is not text, and the text between.
    fn chips(line: &str, plain: bool, label: &str, owner: &gtk::Button) -> gtk::Widget {
        use myna_core::command_output as co;
        let flow = gtk::Box::builder()
            .spacing(4)
            .halign(gtk::Align::Start)
            .build();
        if line.is_empty() {
            let blank = gtk::Label::builder()
                .label(label)
                .xalign(0.0)
                .css_classes(["dim-label"])
                .build();
            flow.append(&blank);
            owner.update_property(&[gtk::accessible::Property::Label(label)]);
            return flow.upcast();
        }
        let raw = if plain {
            line.to_owned()
        } else {
            co::from_readable(line)
        };
        let parts = if plain {
            vec![co::Part::Text(line.to_owned())]
        } else {
            co::parse_readable(line)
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
        let spoken = format!("{label}: {}", model::output_spoken(&raw));
        owner.update_property(&[gtk::accessible::Property::Label(&spoken)]);
        flow.upcast()
    }

    /// The chips that put a part into the line being edited.
    fn inserts(entry: &gtk::Entry) -> gtk::Widget {
        use myna_core::command_output as co;
        let bar = gtk::FlowBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .column_spacing(4)
            .row_spacing(4)
            .min_children_per_line(1)
            .max_children_per_line(5)
            .homogeneous(false)
            .focusable(false)
            .build();
        let add = |part: co::Part| {
            let Some((glyph, name)) = model::part_chip(&part) else {
                return;
            };
            // TRANSLATORS: beside an arrow on a button: what a command types
            // joins to the neighbouring word, with no space.
            let word = match part {
                co::Part::JoinPrevious => format!("{glyph} {}", gettextrs::gettext("joins")),
                co::Part::JoinNext => format!("{} {glyph}", gettextrs::gettext("joins")),
                _ => glyph,
            };
            let button = gtk::Button::builder()
                .label(word)
                .focus_on_click(false)
                .tooltip_text(&name)
                .build();
            button.add_css_class("output-chip");
            crate::processing_ui::name_button(&button, &name);
            let entry = entry.clone();
            button.connect_clicked(move |_| {
                let text = entry.text().to_string();
                match &part {
                    co::Part::NewLine | co::Part::Paragraph => {
                        let glyph = co::to_readable(std::slice::from_ref(&part));
                        let mut at = entry.position();
                        entry.insert_text(&glyph, &mut at);
                        entry.set_position(at);
                    }
                    mark => {
                        entry.set_text(&co::toggle(&text, mark));
                        entry.set_position(-1);
                    }
                }
            });
            let child = gtk::FlowBoxChild::builder()
                .child(&button)
                .focusable(false)
                .build();
            bar.append(&child);
        };
        add(co::Part::NewLine);
        add(co::Part::Paragraph);
        add(co::Part::JoinPrevious);
        add(co::Part::JoinNext);
        add(co::Part::Capitalise);
        bar.upcast()
    }
}

/// The key a row changes and how it builds the change.
fn set_closure(row: &Row) -> (String, impl Fn(String) -> Change + Clone) {
    let key = row.key.clone();
    let at = key.clone();
    (key, move |value| Change::Set {
        key: at.clone(),
        value,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::processing_ui::tests::{all, installed};
    use crate::secret_store::tests::Memory;
    use myna_core::graphs::{Graph, GraphStep, Graphs};
    use myna_core::text_wire::Served;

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
        let task = |task: &str, options: &str| myna_core::text_wire::Task {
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
        let page = open_with(&ui, "g", 0, secrets.clone()).expect("a page");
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
            assert!(!named(&page, "opt-adv")
                .downcast::<adw::ExpanderRow>()
                .unwrap()
                .is_expanded());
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
    fn a_command_output_shows_chips_and_edits_as_readable_text_stored_exactly() {
        crate::ui::on_gtk_thread(|| {
            let (ui, page, _) = setup_with(COMMANDS, &[("cmds", "a = ~\\n~^\nb = \\u0041\n")]);
            let shown = labels_under(&named(&page, "opt-cmds-a-types"));
            assert!(
                shown.contains(&"\u{23ce}".to_string()) && shown.contains(&"Aa".to_string()),
                "chips, not escapes: {shown:?}"
            );
            assert!(
                !shown.iter().any(|t| t.contains('\\')),
                "no raw escape in view: {shown:?}"
            );
            let entry = named(&page, "opt-cmds-a-types-entry")
                .downcast::<gtk::Entry>()
                .unwrap();
            assert_eq!(entry.text(), "\u{21e0}\u{23ce}\u{21e2}\u{21e7}");
            entry.set_text("\u{21e0}\u{b6}\u{21e2}\u{21e7}");
            entry.emit_activate();
            assert_eq!(stored(&ui)["cmds"], "a = ~\\n\\n~^\nb = \\u0041\n");
            let plain = named(&page, "opt-cmds-b-types-entry")
                .downcast::<gtk::Entry>()
                .unwrap();
            assert_eq!(
                plain.text(),
                "\\u0041",
                "a text that would change is shown as written"
            );
        });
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
            let many: String = (0..9).map(|i| format!("w{i} = x\n")).collect();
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
                let editor = ui.editor.borrow();
                let page = &editor.as_ref().unwrap().page;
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
        let task = myna_core::text_wire::Task {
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
