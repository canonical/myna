//! Generic rows for the provider-declared option bodies.

use super::StepSettings;
use super::set_closure;
use gtk4 as gtk;
use gtk4::glib;
use libadwaita as adw;
use libadwaita::prelude::*;
use myna_control::step_options::{self as model, Body, Change, Row};
use myna_graphs::step_options::Invalid;
use std::rc::Rc;

impl StepSettings {
    fn custom_row(self: &Rc<Self>, row: &Row, widget: &str) -> Option<gtk::Widget> {
        let editor = self.custom.get(widget)?;
        let (this, change) = (Rc::downgrade(self), set_closure(row));
        let apply = Rc::new(move |value| {
            this.upgrade()
                .map_or(Ok(()), |this| this.change(change.1(value)))
        });
        let widget = editor(row, apply);
        if !row.title.is_empty() {
            widget.update_property(&[gtk::accessible::Property::Label(&row.title)]);
        }
        if !row.help.is_empty() {
            crate::processing_ui::describe(widget.upcast_ref(), &row.help);
        }
        Some(widget)
    }
    /// The row's "Changed" in words and its Reset, at the end of `row`.
    pub(super) fn marks(self: &Rc<Self>, row: &Row) -> gtk::Box {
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

    pub(super) fn rejected(&self, widget: &impl IsA<gtk::Widget>, why: &Invalid) {
        crate::ui::mark_invalid(widget, true);
        let text = model::invalid_text(why);
        widget.set_tooltip_text(Some(&text));
        if let Some(ui) = self.ui() {
            ui.toast(crate::ui::error_toast(&text));
        }
    }

    pub(super) fn widget(self: &Rc<Self>, row: &Row) -> Option<gtk::Widget> {
        let name = format!("opt-{}", row.key);
        let help = myna_control::markup::escape_markup(&row.help);
        let widget: gtk::Widget = match &row.body {
            Body::Switch(on) => self.switch_row(row, *on),
            Body::Choice { choices, selected } => self.choice_row(row, choices, *selected),
            Body::Set(items) => self.set_row(row, items),
            Body::Custom { widget, .. } => self.custom_row(row, widget)?,
            Body::Text {
                text,
                multiline: false,
            } => self.entry_row(row, text),
            Body::Text {
                text,
                multiline: true,
            } => self.multiline(row, text),
            Body::Number { .. } => self.number_row(row),
            Body::Secret { is_set } => self.secret_row(row, *is_set),
            Body::Table(table) => self.table_row(row, table),
            Body::Group { collapsed, rows } => {
                let group = adw::ExpanderRow::builder()
                    .title(myna_control::markup::escape_markup(&row.title))
                    .subtitle(&help)
                    .expanded(!collapsed)
                    .build();
                for inner in rows {
                    if let Some(widget) = self.widget(inner) {
                        group.add_row(&widget);
                    }
                }
                group.upcast()
            }
        };
        widget.set_widget_name(&name);
        Some(widget)
    }

    fn switch_row(self: &Rc<Self>, row: &Row, on: bool) -> gtk::Widget {
        let help = myna_control::markup::escape_markup(&row.help);
        let switch = adw::SwitchRow::builder()
            .title(myna_control::markup::escape_markup(&row.title))
            .subtitle(&help)
            .active(on)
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

    fn choice_row(
        self: &Rc<Self>,
        row: &Row,
        choices: &[(String, String)],
        selected: usize,
    ) -> gtk::Widget {
        let help = myna_control::markup::escape_markup(&row.help);
        let labels: Vec<&str> = choices.iter().map(|(_, l)| l.as_str()).collect();
        let combo = adw::ComboRow::builder()
            .title(myna_control::markup::escape_markup(&row.title))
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
        combo.set_selected(u32::try_from(selected).unwrap_or(0));
        combo.add_suffix(&self.marks(row));
        if row.plugins {
            combo.add_suffix(&self.plugins_button());
        }
        let values: Vec<String> = choices.iter().map(|(v, _)| v.clone()).collect();
        combo.connect_selected_notify({
            let (this, selected) = (Rc::downgrade(self), selected);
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

    fn entry_row(self: &Rc<Self>, row: &Row, text: &str) -> gtk::Widget {
        let entry = adw::EntryRow::builder()
            .title(myna_control::markup::escape_markup(&row.title))
            .text(text)
            .show_apply_button(true)
            .build();
        entry.add_suffix(&self.marks(row));
        if !row.help.is_empty() {
            crate::processing_ui::describe(entry.upcast_ref(), &row.help);
        }
        if let Some(error) = &row.error {
            crate::ui::mark_invalid(&entry, true);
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

    fn number_row(self: &Rc<Self>, row: &Row) -> gtk::Widget {
        let Body::Number {
            value,
            min,
            max,
            step,
            digits,
            unit,
        } = &row.body
        else {
            unreachable!()
        };
        let help = myna_control::markup::escape_markup(&row.help);
        let adjustment = gtk::Adjustment::new(*value, *min, *max, *step, *step * 10.0, 0.0);
        let spin = adw::SpinRow::new(Some(&adjustment), *step, *digits);
        spin.set_title(&myna_control::markup::escape_markup(&row.title));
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
                    let text = format!("{:.*}", usize::try_from(digits).unwrap_or(0), spin.value());
                    drop(this.change(change.1(text)));
                }
            }
        });
        spin.upcast()
    }

    /// The way to the Plugins page, at the kind of plugin that gives this step.
    pub(super) fn plugins_button(self: &Rc<Self>) -> gtk::Button {
        let button = gtk::Button::builder()
            .label(gettextrs::gettext("Manage Plugins"))
            .valign(gtk::Align::Center)
            .build();
        button.add_css_class("flat");
        button.set_widget_name("opt-manage-plugins");
        let (this, category) = (
            Rc::downgrade(self),
            myna_control::plugins::category_of_task(&self.task.task),
        );
        button.connect_clicked(move |_| {
            if let Some(ui) = this.upgrade().and_then(|this| this.ui()) {
                crate::plugins_ui::open(&ui, category);
            }
        });
        button
    }

    pub(super) fn params_value(&self, key: &str) -> String {
        let options = &self.task.options;
        let spec = myna_graphs::step_options::find(options, key);
        let default = spec
            .map(myna_graphs::step_options::OptionSpec::default_value)
            .unwrap_or_default();
        self.params().get(key).cloned().unwrap_or(default)
    }

    pub(super) fn set_row(self: &Rc<Self>, row: &Row, items: &[model::SetItem]) -> gtk::Widget {
        let on = items.iter().filter(|i| i.on).count();
        let expander = adw::ExpanderRow::builder()
            .title(myna_control::markup::escape_markup(&row.title))
            .subtitle(myna_control::markup::escape_markup(
                &if row.help.is_empty() {
                    // TRANSLATORS: {on} of {all} choices are turned on.
                    gettextrs::gettext("{on} of {all} on")
                        .replace("{on}", &on.to_string())
                        .replace("{all}", &items.len().to_string())
                } else {
                    row.help.clone()
                },
            ))
            .expanded(true)
            .build();
        expander.add_suffix(&self.marks(row));
        for (at, item) in items.iter().enumerate() {
            let switch = adw::SwitchRow::builder()
                .title(myna_control::markup::escape_markup(&item.label))
                .subtitle(myna_control::markup::escape_markup(&item.help))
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

    pub(super) fn multiline(self: &Rc<Self>, row: &Row, text: &str) -> gtk::Widget {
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

    pub(super) fn rejected_label(body: &gtk::Box, text: &str) {
        let label = gtk::Label::builder()
            .label(text)
            .xalign(0.0)
            .css_classes(["error", "caption"])
            .build();
        body.append(&label);
    }

    pub(super) fn secret_row(self: &Rc<Self>, row: &Row, is_set: bool) -> gtk::Widget {
        let title = if is_set {
            // TRANSLATORS: {setting} is a setting's name, such as "API key".
            gettextrs::gettext("{setting} (saved in your keyring)").replace("{setting}", &row.title)
        } else {
            row.title.clone()
        };
        let entry = adw::PasswordEntryRow::builder()
            .title(myna_control::markup::escape_markup(&title))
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
                        ui.toast(crate::ui::error_toast(&gettextrs::gettext(
                            "Could not save to your keyring",
                        )));
                    }
                }
            }
        });
        entry.upcast()
    }
}
