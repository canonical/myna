//! Model Settings page construction, focus/scroll preservation, and rows.

use std::collections::BTreeMap;
use std::rc::Rc;

use gtk::glib;
use gtk4 as gtk;
use libadwaita as adw;
use libadwaita::prelude::*;

use crate::ui;
use myna_control::backend_controller::{BackendController, BackendPage, ConnectionKind};
use myna_control::diagnostics;
use myna_control::domain::{ActiveBackendState, ConfigValue};
use myna_control::markup::escape_markup;
use myna_control::model_family::model_family;
use myna_control::presentation::{ControlType, PresentationRow, Sensitivity};

use super::apply::ApplyingView;
use super::diagnostics::{refresh_control_state, service_state_label};
use super::{BackendUi, FollowsModel};

pub(super) struct BackendFocus {
    pub(super) widget_name: glib::GString,
    pub(super) entry: Option<EntryFocus>,
}

/// What a rebuild must hand back to the entry row the user is typing in.
pub(super) struct EntryFocus {
    text: glib::GString,
    cursor_position: i32,
}

impl BackendUi {
    /// Keeps Model Settings showing the single active backend, or why there
    /// is none. Called whenever the active-backend snapshot changes.
    pub(super) fn sync_backend_tab(self: &Rc<Self>) {
        let state = self.active_backend.snapshot().active_state();
        if self.shown_state.borrow().as_ref() == Some(&state) {
            return;
        }
        if let Some(name) = self.shown_backend() {
            self.controller.cancel_page(&name);
        }
        *self.shown_state.borrow_mut() = Some(state.clone());
        let opened = self
            .opened
            .borrow()
            .as_ref()
            .map(|opened| opened.snap.clone());
        if let Some(name) = opened {
            self.rebuild_backend_page(&name);
            return;
        }
        let (title, description) = match state {
            ActiveBackendState::Connected(identity) => {
                let name = identity.provider();
                self.rebuild_backend_page(name);
                if self.backend_tab_shown.get() {
                    self.trigger_snapshot(name);
                }
                return;
            }
            ActiveBackendState::Disconnected => (
                gettextrs::gettext("No active model"),
                gettextrs::gettext("Choose a model in a setup's model menu."),
            ),
            ActiveBackendState::MultiplyConnected(_) => (
                gettextrs::gettext("No model chosen for dictation"),
                gettextrs::gettext(
                    "Several models are connected. Choose the one dictation uses in a dictation setup's model menu.",
                ),
            ),
        };
        self.detach_model_groups();
        let page = model_status_page(&title, &description, "emblem-system-symbolic");
        self.backend_slot.set_child(Some(&page));
    }

    /// The groups `snap_name`'s family takes, off any page, for the shown
    /// backend's page to show.
    fn model_groups_for(&self, snap_name: &str) -> Vec<adw::PreferencesGroup> {
        self.detach_model_groups();
        let Some(family) = myna_core::language::ModelFamily::from_id(snap_name) else {
            return Vec::new();
        };
        self.follows_model
            .iter()
            .filter(|follows| (follows.takes)(family))
            .map(|follows| follows.group.clone())
            .collect()
    }

    fn detach_model_groups(&self) {
        for FollowsModel { group, .. } in &self.follows_model {
            if let Some(page) = group
                .ancestor(adw::PreferencesPage::static_type())
                .and_downcast::<adw::PreferencesPage>()
            {
                page.remove(group);
            }
        }
    }

    /// Who else runs on `snap`, when a setup opened its page.
    fn shared_note(&self, snap: &str) -> Option<String> {
        self.opened
            .borrow()
            .as_ref()
            .filter(|opened| opened.snap == snap)
            .and_then(|opened| opened.shared.clone())
    }

    /// The snap whose page Model Settings shows, if any.
    pub(super) fn shown_backend(&self) -> Option<String> {
        if let Some(opened) = self.opened.borrow().as_ref() {
            return Some(opened.snap.clone());
        }
        self.active_model()
    }

    /// The model Model Settings shows with no setup's choice, whose page
    /// holds dictation's own choices.
    pub(super) fn active_model(&self) -> Option<String> {
        match self.shown_state.borrow().as_ref() {
            Some(ActiveBackendState::Connected(identity)) => Some(identity.provider().to_owned()),
            _ => None,
        }
    }

    pub(super) fn rebuild_backend_page(self: &Rc<Self>, snap_name: &str) {
        let focus = self.backend_focus(snap_name);
        let Some(page) = self.controller.page(snap_name) else {
            return;
        };
        // The page is kept and refilled, so it stays where it was scrolled.
        let widget = self.backend_page.clone();
        if focus.is_some() {
            // Removed with the focus, a row makes GTK 4.14 focus the next
            // one it finds and scroll there.
            if let Some(window) = self.backend_slot.root().and_downcast::<gtk::Window>() {
                GtkWindowExt::set_focus(&window, None::<&gtk::Widget>);
            }
        }
        populate_backend_page(&widget, &page, self);
        if self.shown_backend().as_deref() == Some(snap_name) {
            if self.backend_slot.child().as_ref() != Some(widget.upcast_ref()) {
                self.backend_slot.set_child(Some(&widget));
            }
            if let Some(focus) = focus {
                self.restore_backend_focus(&focus);
            }
        }
    }

    pub(super) fn backend_focus(&self, snap_name: &str) -> Option<BackendFocus> {
        if self.shown_backend().as_deref() != Some(snap_name) {
            return None;
        }
        let page = self.backend_page.clone();
        let window = self.backend_slot.root()?.downcast::<gtk::Window>().ok()?;
        let mut current = GtkWindowExt::focus(&window);
        while let Some(widget) = current {
            let widget_name = widget.widget_name();
            if widget_name.starts_with("myna-setting-") {
                let entry = widget
                    .clone()
                    .downcast::<adw::EntryRow>()
                    .ok()
                    .map(|entry| EntryFocus {
                        text: entry.text(),
                        cursor_position: entry.position(),
                    });
                return Some(BackendFocus { widget_name, entry });
            }
            if widget == page.clone().upcast::<gtk::Widget>() {
                break;
            }
            current = widget.parent();
        }
        None
    }

    pub(super) fn restore_backend_focus(&self, focus: &BackendFocus) {
        let Some(page) = self.backend_slot.child() else {
            return;
        };
        let Some(widget) = find_named_descendant(&page, &focus.widget_name)
            .filter(|widget| widget.can_focus() && widget.is_sensitive())
        else {
            return;
        };
        // The rebuilt row is where the old one was, but not yet laid out:
        // scrolling to it now would scroll to nowhere.
        let viewport = widget
            .ancestor(gtk::Viewport::static_type())
            .and_downcast::<gtk::Viewport>();
        if let Some(viewport) = &viewport {
            viewport.set_scroll_to_focus(false);
        }
        match widget.downcast::<adw::EntryRow>() {
            Ok(entry) => {
                // Focusing an entry selects its text, which the user did not.
                if let Some(text) = descendants(entry.upcast_ref())
                    .into_iter()
                    .find_map(|widget| widget.downcast::<gtk::Text>().ok())
                {
                    text.grab_focus_without_selecting();
                }
                match focus.entry.as_ref() {
                    // Text the user has not applied yet survives a rebuild.
                    Some(focus) => {
                        entry.set_text(&focus.text);
                        entry.set_position(focus.cursor_position);
                    }
                    None => entry.set_position(-1),
                }
            }
            Err(widget) => {
                widget.grab_focus();
            }
        }
        if let Some(viewport) = &viewport {
            viewport.set_scroll_to_focus(true);
        }
    }
}

pub(super) fn display_title_for(snap_name: &str) -> String {
    model_family(snap_name).name
}

/// The row that offers the way out of "no model fits": its name is how the
/// apply's progress finds it.
pub(super) const ENGINE_RECOVERY: &str = "myna-engine-recovery";

fn engine_recovery_row(
    snap: &str,
    ui: &Rc<BackendUi>,
    applying: Option<&ApplyingView>,
) -> adw::ActionRow {
    let title = gettextrs::gettext("Switch back to the automatic engine");
    let row = adw::ActionRow::builder().title(&title).build();
    row.set_widget_name(ENGINE_RECOVERY);
    if let Some(applying) = applying {
        row.set_subtitle(&escape_markup(&applying.progress));
        row.add_suffix(&progress_spinner());
        row.set_sensitive(false);
        return row;
    }
    row.set_sensitive(ui::capabilities::can_configure_backends());
    let button = gtk::Button::builder()
        .label(gettextrs::gettext("Switch"))
        .valign(gtk::Align::Center)
        .css_classes(["suggested-action"])
        .build();
    button.update_property(&[gtk::accessible::Property::Label(&title)]);
    let (ui, snap) = (Rc::downgrade(ui), snap.to_owned());
    button.connect_clicked(move |_| {
        if let Some(ui) = ui.upgrade() {
            ui.request_automatic_engine(&snap);
        }
    });
    row.add_suffix(&button);
    row.set_activatable_widget(Some(&button));
    row
}

pub(super) fn setting_widget_name(key: &str) -> String {
    format!("myna-setting-{}", key.replace('.', "-"))
}

/// Model Settings' group for the spoken-language row, which General's
/// settings page fills.
pub(crate) fn spoken_language_group() -> adw::PreferencesGroup {
    adw::PreferencesGroup::builder()
        .title(gettextrs::gettext("Language"))
        .description(gettextrs::gettext(
            "A code such as en, fr or zh. Leave it empty to detect the language.",
        ))
        .build()
}

/// Widget name of a row General builds from `GSettings` and Model Settings
/// shows, so a page rebuild hands focus back to it.
pub(crate) fn client_setting_widget_name(key: &str) -> String {
    setting_widget_name(&format!("client-{key}"))
}

pub(super) const APPLY_PROGRESS_INTERVAL: std::time::Duration = std::time::Duration::from_secs(1);
/// Widget name of the progress line an entry row shows while it changes.
pub(super) const APPLY_PROGRESS: &str = "myna-apply-progress";

pub(super) fn descendants(root: &gtk::Widget) -> Vec<gtk::Widget> {
    let mut found = Vec::new();
    let mut child = root.first_child();
    while let Some(widget) = child {
        child = widget.next_sibling();
        found.extend(descendants(&widget));
        found.push(widget);
    }
    found
}

pub(super) fn find_named_descendant(root: &gtk::Widget, name: &str) -> Option<gtk::Widget> {
    if root.widget_name() == name {
        return Some(root.clone());
    }
    let mut child = root.first_child();
    while let Some(widget) = child {
        if let Some(found) = find_named_descendant(&widget, name) {
            return Some(found);
        }
        child = widget.next_sibling();
    }
    None
}

fn model_status_page(title: &str, description: &str, icon: &str) -> adw::NavigationPage {
    let page = ui::StatusPage::new();
    page.set_status(title, description, icon);
    page.upcast()
}

/// Fills `page_widget` with `page`'s groups, replacing what it showed.
#[expect(
    clippy::too_many_lines,
    reason = "pre-existing long function; tracked for burn-down in split-config-monoliths-and-tighten-layering"
)]
fn populate_backend_page(page_widget: &ui::BackendPage, page: &BackendPage, ui: &Rc<BackendUi>) {
    let mut groups = Vec::new();
    let title = display_title_for(page.identity().provider());
    page_widget.set_display_title(&title);

    let overview = adw::PreferencesGroup::builder()
        .title(gettextrs::gettext("Overview"))
        .description(escape_markup(&overview_description(page)))
        .build();
    let refresh = gtk::Button::builder()
        .icon_name("view-refresh-symbolic")
        .valign(gtk::Align::Center)
        .build();
    overview.set_header_suffix(Some(&refresh));
    let short = page.short_status();
    let health = adw::ActionRow::builder()
        .title(gettextrs::gettext("Connection"))
        .subtitle(escape_markup(&match short.connection {
            ConnectionKind::Connected => gettextrs::gettext("Connected to Myna."),
            ConnectionKind::Disconnected => gettextrs::gettext("Not connected to Myna."),
        }))
        .build();
    overview.add(&health);
    if let Some(model) = &short.active_model {
        let model_row = adw::ActionRow::builder()
            .title(gettextrs::gettext("Active model"))
            .subtitle(escape_markup(model))
            .build();
        overview.add(&model_row);
    }
    let engine_row = adw::ActionRow::builder()
        .title(gettextrs::gettext("Active engine"))
        .subtitle(escape_markup(&match &short.active_engine {
            Some(engine) => engine.clone(),
            None if !ui::capabilities::can_configure_backends() => {
                gettextrs::gettext("None selected.")
            }
            None => gettextrs::gettext("None selected. Choose one below."),
        }))
        .build();
    overview.add(&engine_row);
    if let Some(status) = page.snapshot().and_then(|snapshot| snapshot.status()) {
        let services = status
            .services()
            .iter()
            .map(|service| {
                format!(
                    "{}: {}",
                    service.name(),
                    service_state_label(service.state())
                )
            })
            .collect::<Vec<_>>();
        let service_row = adw::ActionRow::builder()
            .title(gettextrs::gettext("Services"))
            .subtitle(escape_markup(&if services.is_empty() {
                gettextrs::gettext("No service health reported")
            } else {
                services.join(" · ")
            }))
            .build();
        overview.add(&service_row);
        for notice in status.notices() {
            let notice_row = adw::ActionRow::builder()
                .title(gettextrs::gettext("Needs attention"))
                .subtitle(escape_markup(notice))
                .build();
            overview.add(&notice_row);
        }
        if status.no_model_fits() {
            overview.add(&engine_recovery_row(
                page.identity().provider(),
                ui,
                ui.apply_state_view(page.identity().provider()).as_ref(),
            ));
        }
    }
    groups.push(overview);
    if let Some(shared) = ui.shared_note(page.identity().provider()) {
        groups.push(adw::PreferencesGroup::builder().description(shared).build());
    }
    if ui.shown_backend().as_deref() == Some(page.identity().provider()) {
        if ui.active_model().as_deref() == Some(page.identity().provider()) {
            groups.extend(ui.model_groups_for(page.identity().provider()));
        } else {
            ui.detach_model_groups();
        }
    }

    if page.loading() && page.snapshot().is_none() {
        let loading = adw::PreferencesGroup::builder()
            .title(gettextrs::gettext("Loading"))
            .description(gettextrs::gettext("Reading this model's settings…"))
            .build();
        groups.push(loading);
    } else if let Some(snapshot) = page.snapshot() {
        if snapshot.configuration().is_empty()
            && snapshot.models().is_none()
            && snapshot.engines().is_none()
        {
            let empty = adw::PreferencesGroup::builder()
                .title(gettextrs::gettext("No configuration reported"))
                .description(gettextrs::gettext(
                    "The model answered but reported no settings to change.",
                ))
                .build();
            groups.push(empty);
        }
        groups.extend(configuration_groups(page, ui));
    }

    if page.partial() {
        let details = adw::PreferencesGroup::builder()
            .title(gettextrs::gettext("Some data is unavailable"))
            .description(gettextrs::gettext(
                "Raw failure details are recorded on the Diagnostics page.",
            ))
            .build();
        groups.push(details);
    }

    let applying = ui.apply_state_view(page.identity().provider()).is_some();
    let (refresh_enabled, refresh_label) = refresh_control_state(page.loading(), applying);
    refresh.set_icon_name(if page.loading() || applying {
        "content-loading-symbolic"
    } else {
        "view-refresh-symbolic"
    });
    refresh.set_tooltip_text(Some(&refresh_label));
    refresh.set_sensitive(refresh_enabled);
    refresh.update_property(&[gtk::accessible::Property::Label(&refresh_label)]);
    let actions = gio::SimpleActionGroup::new();
    let refresh_action = gio::SimpleAction::new("refresh", None);
    refresh_action.set_enabled(refresh_enabled);
    let snap_name = page.identity().provider().to_owned();
    refresh_action.connect_activate({
        let controller = Rc::downgrade(&ui.controller);
        let snap = snap_name.clone();
        move |_, _| {
            if let Some(controller) = controller.upgrade() {
                trigger_manual_refresh(&controller, &snap);
            }
        }
    });
    actions.add_action(&refresh_action);
    page_widget.insert_action_group("backend", Some(&actions));
    refresh.set_action_name(Some("backend.refresh"));
    page_widget.set_groups(groups);
}

fn overview_description(page: &BackendPage) -> String {
    let mut description = format!(
        "{} ({}).",
        display_title_for(page.identity().provider()),
        page.identity().provider()
    );
    if page.loading() {
        description.push(' ');
        description.push_str(&gettextrs::gettext("Refreshing…"));
    }
    description
}

fn configuration_groups(page: &BackendPage, ui: &Rc<BackendUi>) -> Vec<adw::PreferencesGroup> {
    let applying = ui.apply_state_view(page.identity().provider());
    let mut groups: BTreeMap<myna_control::presentation::PresentationGroup, adw::PreferencesGroup> =
        BTreeMap::new();
    let mut notice = Vec::new();
    if !ui::capabilities::can_configure_backends() {
        notice.push(
            adw::PreferencesGroup::builder()
                .description(gettextrs::gettext(
                    "How Myna is installed sets these. They are shown as the model reports them.",
                ))
                .build(),
        );
    }
    for row in page.rows() {
        if row.metadata().diagnostics_only() {
            continue;
        }
        let key = row.metadata().group();
        let group = groups.entry(key).or_insert_with(|| {
            adw::PreferencesGroup::builder()
                .title(group_title(key))
                .description(group_description(key))
                .build()
        });
        group.add(&build_row_widget(row, ui, page, applying.as_ref()));
    }
    notice.extend(groups.into_values());
    notice
}

fn group_title(group: myna_control::presentation::PresentationGroup) -> String {
    match group {
        myna_control::presentation::PresentationGroup::General => gettextrs::gettext("General"),
        myna_control::presentation::PresentationGroup::Runtime => gettextrs::gettext("Runtime"),
        myna_control::presentation::PresentationGroup::Advanced => gettextrs::gettext("Advanced"),
        myna_control::presentation::PresentationGroup::Sensitive => gettextrs::gettext("Sensitive"),
    }
}

fn group_description(group: myna_control::presentation::PresentationGroup) -> String {
    match group {
        myna_control::presentation::PresentationGroup::General => {
            gettextrs::gettext("Common settings for this model.")
        }
        myna_control::presentation::PresentationGroup::Runtime => {
            gettextrs::gettext("Runtime and performance related settings.")
        }
        myna_control::presentation::PresentationGroup::Advanced => {
            gettextrs::gettext("Advanced settings.")
        }
        myna_control::presentation::PresentationGroup::Sensitive => {
            gettextrs::gettext("Internal and sensitive values are shown for diagnostics only.")
        }
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "pre-existing long function; tracked for burn-down in split-config-monoliths-and-tighten-layering"
)]
fn build_row_widget(
    row: &PresentationRow,
    ui: &Rc<BackendUi>,
    page: &BackendPage,
    applying: Option<&ApplyingView>,
) -> gtk::Widget {
    let snap = page.identity().provider().to_owned();
    let key = row.key().to_owned();
    let metadata = row.metadata();
    let title = metadata.title();
    let description = metadata.explanation();
    let editable = applying.is_none() && ui::capabilities::can_configure_backends();
    // The row being changed shows the value it is changing to and what the
    // change is doing.
    let changing = applying.filter(|applying| applying.key == key);
    let value = changing.map_or(row.value(), |changing| &changing.value);
    let progress = changing.map(|changing| changing.progress.as_str());
    if metadata.diagnostics_only() {
        let value = if metadata.sensitivity() == Sensitivity::Sensitive {
            gettextrs::gettext("Sensitive value (redacted)")
        } else {
            diagnostics::redact_text(&config_value_display(value))
        };
        let action = adw::ActionRow::builder()
            .title(title)
            .subtitle(escape_markup(&value))
            .build();
        action.set_activatable(false);
        action.set_sensitive(editable);
        action
            .upcast_ref::<gtk::Widget>()
            .update_property(&[gtk::accessible::Property::Description(description)]);
        return action.upcast();
    }
    let changed = {
        let ui = Rc::downgrade(ui);
        move |value: ConfigValue| {
            if let Some(ui) = ui.upgrade() {
                ui.request_change(&snap, &key, value);
            }
        }
    };
    match metadata.control() {
        ControlType::Toggle => {
            let switch = adw::SwitchRow::builder()
                .title(title)
                .subtitle(description)
                .active(matches!(value, ConfigValue::Boolean(true)))
                .build();
            switch.set_widget_name(&setting_widget_name(row.key()));
            switch
                .upcast_ref::<gtk::Widget>()
                .update_property(&[gtk::accessible::Property::Description(description)]);
            switch.set_sensitive(editable);
            show_row_progress(switch.upcast_ref(), progress);
            switch.connect_active_notify(move |row| changed(ConfigValue::Boolean(row.is_active())));
            switch.upcast()
        }
        ControlType::Choice => {
            let choices = row.choices();
            let model =
                gtk::StringList::new(&choices.iter().map(String::as_str).collect::<Vec<_>>());
            let combo = adw::ComboRow::builder()
                .title(title)
                .subtitle(description)
                .model(&model)
                .build();
            combo.set_widget_name(&setting_widget_name(row.key()));
            combo
                .upcast_ref::<gtk::Widget>()
                .update_property(&[gtk::accessible::Property::Description(description)]);
            combo.set_sensitive(editable);
            show_row_progress(combo.upcast_ref(), progress);
            if let ConfigValue::Text(current) = value
                && let Some(index) = choices.iter().position(|choice| choice == current)
            {
                combo.set_selected(u32::try_from(index).unwrap_or(u32::MAX));
            }
            let choices = choices.to_vec();
            combo.connect_selected_notify(move |row| {
                if let Some(choice) = usize::try_from(row.selected())
                    .ok()
                    .and_then(|i| choices.get(i))
                {
                    changed(ConfigValue::Text(choice.clone()));
                }
            });
            combo.upcast()
        }
        ControlType::ReadOnly => {
            let action = adw::ActionRow::builder()
                .title(title)
                .subtitle(escape_markup(&config_value_display(value)))
                .build();
            action.set_activatable(false);
            action.set_sensitive(editable);
            action
                .upcast_ref::<gtk::Widget>()
                .update_property(&[gtk::accessible::Property::Description(description)]);
            action.upcast()
        }
        ControlType::Number | ControlType::Text => {
            let entry = adw::EntryRow::builder()
                .title(title)
                .text(config_value_display(value))
                .show_apply_button(true)
                .build();
            entry.set_widget_name(&setting_widget_name(row.key()));
            entry.set_tooltip_text(Some(description));
            entry
                .upcast_ref::<gtk::Widget>()
                .update_property(&[gtk::accessible::Property::Description(description)]);
            entry.set_sensitive(editable);
            if let Some(progress) = progress {
                // An entry row has no subtitle: the line goes at its end.
                let label = gtk::Label::builder()
                    .label(progress)
                    .ellipsize(gtk::pango::EllipsizeMode::End)
                    .css_classes(["dim-label"])
                    .build();
                label.set_widget_name(APPLY_PROGRESS);
                entry.add_suffix(&label);
                entry.add_prefix(&progress_spinner());
                hold_while_changing(entry.upcast_ref());
                // Its pencil would say the row can be edited.
                for icon in descendants(entry.upcast_ref()) {
                    if icon.has_css_class("edit-icon") {
                        icon.set_visible(false);
                    }
                }
            }
            let control = metadata.control();
            // Applies on Enter or the apply button, never per keystroke.
            entry.connect_apply(move |row| {
                changed(parse_editable_value(control, row.text().as_str()));
            });
            entry.upcast()
        }
    }
}

/// Shows the change `row` is making in its subtitle.
fn show_row_progress(row: &adw::ActionRow, progress: Option<&str>) {
    let Some(progress) = progress else {
        return;
    };
    row.set_subtitle(&escape_markup(progress));
    row.add_prefix(&progress_spinner());
    hold_while_changing(row.upcast_ref());
}

fn progress_spinner() -> gtk::Spinner {
    let spinner = gtk::Spinner::new();
    spinner.start();
    spinner
}

/// The changing row stays sensitive but takes no input: insensitive, it
/// would dim its progress line with the other rows.
fn hold_while_changing(row: &gtk::Widget) {
    row.set_sensitive(true);
    row.set_can_target(false);
    row.set_can_focus(false);
    row.update_state(&[gtk::accessible::State::Busy(true)]);
}

fn parse_editable_value(control: ControlType, raw: &str) -> ConfigValue {
    if control == ControlType::Number {
        if let Ok(integer) = raw.trim().parse::<i64>() {
            return ConfigValue::Integer(integer);
        }
        if let Ok(number) = raw.trim().parse::<f64>() {
            return ConfigValue::Number(number);
        }
    }
    ConfigValue::Text(raw.to_owned())
}

pub(super) fn config_value_display(value: &ConfigValue) -> String {
    match value {
        ConfigValue::Null => String::new(),
        ConfigValue::Boolean(true) => "true".to_owned(),
        ConfigValue::Boolean(false) => "false".to_owned(),
        ConfigValue::Integer(number) => number.to_string(),
        ConfigValue::Number(number) => number.to_string(),
        ConfigValue::Text(text) => text.clone(),
    }
}

fn trigger_manual_refresh(controller: &Rc<BackendController>, snap_name: &str) {
    let Some(repository) = controller.repository().cloned() else {
        return;
    };
    let Some(request) = controller.begin_snapshot(snap_name) else {
        return;
    };
    let token = request.token();
    let Some(identity) = controller
        .page(snap_name)
        .map(|page| page.identity().clone())
    else {
        return;
    };
    let controller_weak = Rc::downgrade(controller);
    glib::spawn_future_local(async move {
        let snapshot = repository.read_snapshot(&identity, token.clone()).await;
        if token.is_cancelled() {
            return;
        }
        if let Some(controller) = controller_weak.upgrade() {
            controller.complete_snapshot(request, snapshot);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::super::catalog::tests::general_ui;
    use super::super::tests::*;
    use super::super::*;
    use super::*;
    #[test]
    fn parse_editable_value_prefers_integer_then_number_then_text() {
        assert_eq!(
            parse_editable_value(ControlType::Number, "42"),
            ConfigValue::Integer(42)
        );
        assert_eq!(
            parse_editable_value(ControlType::Number, "3.5"),
            ConfigValue::Number(3.5)
        );
        assert_eq!(
            parse_editable_value(ControlType::Text, "hello"),
            ConfigValue::Text("hello".to_owned())
        );
    }

    fn spoken_language_ui(connections: Wiring) -> (Rc<BackendUi>, adw::EntryRow, gtk::Window) {
        ui::register_resources();
        let row = adw::EntryRow::builder()
            .title("Spoken language")
            .name(client_setting_widget_name("language"))
            .build();
        let group = adw::PreferencesGroup::new();
        group.add(&row);
        let TestUi { ui, view_stack } = test_ui_full(
            discovered(connections),
            vec![FollowsModel::spoken_language(group)],
        );
        view_stack.set_visible_child_name("model-settings");
        let window = gtk::Window::builder().child(&view_stack).build();
        window.present();
        ui.sync_active_backend();
        (ui, row, window)
    }

    fn on_model_tab(ui: &BackendUi, row: &adw::EntryRow) -> bool {
        ui.backend_slot
            .child()
            .is_some_and(|page| row.is_ancestor(&page))
    }

    fn rediscover_as(ui: &Rc<BackendUi>, connections: Wiring) {
        let request = ui.controller.begin_discovery();
        let snapshot = wired(connections);
        ui.controller.complete_discovery(request, Ok(snapshot));
        ui.sync_active_backend();
    }

    #[test]
    fn the_spoken_language_shows_on_the_model_tab_for_the_models_that_take_it() {
        on_gtk_thread(|| {
            let (ui, row, _window) = spoken_language_ui(WHISPER_CONNECTED_PARAKEET_INSTALLED);
            assert!(on_model_tab(&ui, &row), "missing with Whisper active");

            rediscover_as(&ui, PARAKEET_CONNECTED_WHISPER_INSTALLED);
            assert!(!on_model_tab(&ui, &row), "shown with Parakeet active");
            assert!(row.root().is_none(), "left on a page with Parakeet active");

            rediscover_as(&ui, WHISPER_CONNECTED_PARAKEET_INSTALLED);
            assert!(on_model_tab(&ui, &row), "missing after switching back");

            rediscover_as(&ui, NEITHER_CONNECTED);
            assert!(row.root().is_none(), "left on a page with nothing active");
        });
    }

    #[test]
    fn the_spoken_language_shows_with_funasr_active() {
        on_gtk_thread(|| {
            let (ui, row, _window) =
                spoken_language_ui((&["myna-parakeet", "myna-funasr"], &["myna-funasr"]));
            assert!(on_model_tab(&ui, &row), "missing with FunASR active");
            rediscover_as(&ui, PARAKEET_CONNECTED_WHISPER_INSTALLED);
            assert!(!on_model_tab(&ui, &row), "shown with Parakeet active");
        });
    }

    #[test]
    fn a_rebuilt_whisper_page_keeps_the_spoken_language_focused() {
        on_gtk_thread(|| {
            let (ui, row, window) = spoken_language_ui(WHISPER_CONNECTED_PARAKEET_INSTALLED);
            row.set_text("fr");
            row.grab_focus();
            row.set_position(1);

            ui.rebuild_backend_page("myna-whisper");
            // GTK moves the focus off a detached widget on a later idle.
            while glib::MainContext::default().iteration(false) {}

            assert!(on_model_tab(&ui, &row));
            let focus = GtkWindowExt::focus(&window).expect("a focus widget");
            assert!(
                focus.is_focus() && focus.is_ancestor(&row),
                "focus left the row"
            );
            assert_eq!(row.text().as_str(), "fr");
            assert_eq!(row.position(), 1);
        });
    }

    fn parakeet_loading(ui: &BackendUi) -> bool {
        ui.controller
            .page("myna-parakeet")
            .expect("parakeet discovered")
            .loading()
    }

    #[test]
    fn the_active_backend_is_read_only_once_its_tab_is_shown() {
        on_gtk_thread(|| {
            let TestUi { ui, .. } = test_ui(discovered(PARAKEET_CONNECTED));
            ui.sync_active_backend();
            assert!(!parakeet_loading(&ui));

            ui.set_backend_shown(true);
            assert!(parakeet_loading(&ui));
        });
    }

    #[test]
    fn leaving_the_backend_tab_cancels_its_read() {
        on_gtk_thread(|| {
            let TestUi { ui, .. } = test_ui(discovered(PARAKEET_CONNECTED));
            ui.sync_active_backend();
            ui.set_backend_shown(true);
            assert!(parakeet_loading(&ui));

            ui.set_backend_shown(false);
            assert!(!parakeet_loading(&ui));
        });
    }

    #[test]
    fn moving_between_other_tabs_leaves_a_read_running() {
        on_gtk_thread(|| {
            let TestUi { ui, view_stack } = test_ui(discovered(PARAKEET_CONNECTED));
            ui.sync_active_backend();
            view_stack.set_visible_child_name("diagnostics");
            ui.trigger_snapshot("myna-parakeet");

            view_stack.set_visible_child_name("general");
            assert!(parakeet_loading(&ui));
        });
    }

    #[test]
    fn a_machine_with_no_active_backend_says_so_on_the_backend_tab() {
        on_gtk_thread(|| {
            let TestUi { ui, .. } = test_ui(discovered(PARAKEET_DISCONNECTED));
            ui.sync_active_backend();

            let page = ui
                .backend_slot
                .child()
                .expect("the model tab shows a page")
                .downcast::<ui::StatusPage>()
                .expect("a status page");
            assert_eq!(page.status().title(), "No active model");
            assert_eq!(
                page.status().icon_name().as_deref(),
                Some("emblem-system-symbolic"),
                "the status page wears Model Settings' gear"
            );
        });
    }

    fn model_settings_from(own: Option<&str>) -> (Rc<BackendUi>, Vec<String>) {
        let ui = general_ui(PARAKEET_CONNECTED_WHISPER_INSTALLED);
        let (processing, _page) =
            crate::processing_ui::tests::installed(&myna_graphs::graphs::Graphs::shipped());
        let hub = Rc::downgrade(&ui);
        processing.set_model_hub(hub);
        let mut graph = myna_graphs::graphs::Graph::new("mine", "Mine", Vec::new());
        graph.model.provider = own.map(str::to_owned);
        let chip = crate::graphs_ui::model_chip_with(&processing, &graph, "Model", true);
        let popover = chip.popover().expect("the chip's popover");
        let open = descendants(popover.upcast_ref())
            .into_iter()
            .filter_map(|widget| widget.downcast::<gtk::Button>().ok())
            .find(|button| button.label().as_deref() == Some("Model Settings"))
            .expect("a Model Settings button");
        open.emit_clicked();
        let texts = descendants(ui.backend_page.upcast_ref())
            .into_iter()
            .filter_map(|widget| widget.downcast::<gtk::Label>().ok())
            .map(|label| label.label().to_string())
            .collect();
        (ui, texts)
    }

    /// The chip's menu: its radios, and whether "Change the Shared Model" is
    /// offered, under `capabilities`.
    fn chip_menu_under(
        capabilities: myna_control::runtime::RuntimeCapabilities,
    ) -> (Vec<(String, bool)>, bool) {
        let _profile = ui::capabilities::scoped(capabilities);
        let ui = general_ui(PARAKEET_CONNECTED_WHISPER_INSTALLED);
        let (processing, _page) =
            crate::processing_ui::tests::installed(&myna_graphs::graphs::Graphs::shipped());
        let hub = Rc::downgrade(&ui);
        processing.set_model_hub(hub);
        let graph = myna_graphs::graphs::Graph::new("mine", "Mine", Vec::new());
        let chip = crate::graphs_ui::model_chip_with(&processing, &graph, "Model", true);
        let popover = chip.popover().expect("the chip's popover");
        let widgets = descendants(popover.upcast_ref());
        let radios = widgets
            .iter()
            .filter_map(|widget| widget.clone().downcast::<gtk::CheckButton>().ok())
            .map(|radio| {
                (
                    radio.label().unwrap_or_default().to_string(),
                    radio.is_sensitive(),
                )
            })
            .collect();
        let change = widgets
            .iter()
            .filter_map(|widget| widget.clone().downcast::<gtk::Button>().ok())
            .any(|button| button.label().as_deref() == Some("Change the Shared Model"));
        (radios, change)
    }

    #[test]
    fn a_runtime_that_switches_nothing_shows_the_model_in_use_and_offers_no_switch() {
        on_gtk_thread(|| {
            let (radios, change) = chip_menu_under(myna_control::runtime::RuntimeCapabilities::ALL);
            assert!(change, "the shared model can be changed");
            assert!(radios.iter().any(|(_, sensitive)| *sensitive), "{radios:?}");
            let (radios, change) =
                chip_menu_under(myna_control::runtime::RuntimeCapabilities::READ_ONLY);
            assert!(!change);
            assert!(!radios.is_empty(), "the menu still lists the models");
            assert!(
                radios.iter().all(|(_, sensitive)| !*sensitive),
                "{radios:?}"
            );
        });
    }

    #[test]
    fn a_setup_on_whisper_opens_whispers_settings() {
        on_gtk_thread(|| {
            let (ui, _) = model_settings_from(Some("myna-whisper"));
            assert_eq!(ui.backend_page.title(), "Whisper");
        });
    }

    #[test]
    fn a_setup_naming_no_model_opens_myna_models_settings() {
        on_gtk_thread(|| {
            let (ui, _) = model_settings_from(None);
            assert_eq!(ui.backend_page.title(), "Parakeet");
        });
    }

    #[test]
    fn the_page_says_who_else_runs_on_the_model() {
        on_gtk_thread(|| {
            let (_ui, texts) = model_settings_from(None);
            assert!(
                texts.iter().any(|text| text.starts_with("Also used by ")),
                "{texts:?}"
            );
            let (_ui, texts) = model_settings_from(Some("myna-whisper"));
            assert!(
                !texts.iter().any(|text| text.starts_with("Also used by ")),
                "{texts:?}"
            );
        });
    }

    /// A subtitle as the person reads it: the row keeps markup, which
    /// libadwaita versions store differently.
    fn shown(subtitle: &str) -> String {
        gtk::pango::parse_markup(subtitle, '\0')
            .map_or_else(|_| subtitle.to_string(), |(_, text, _)| text.to_string())
    }

    /// The notice rows a backend page shows for `status`, and whether the
    /// page was built at all (its Services row is there).
    fn notice_rows(status: &str) -> (Vec<String>, bool) {
        let rows = rows_titled(status, None, &["Needs attention", "Services"]);
        (rows[0].clone(), !rows[1].is_empty())
    }

    /// The subtitles of a backend page's rows with each title, for `status`
    /// on `device`. Call it inside `on_gtk_thread`: without a display that
    /// skips the closure, and a result carried out of it would read as no
    /// rows.
    fn rows_titled(status: &str, device: Option<&str>, wanted: &[&str]) -> Vec<Vec<String>> {
        let TestUi { ui, .. } = test_ui(BackendController::detached());
        let request = ui.controller.begin_discovery();
        ui.controller
            .complete_discovery(request, Ok(wired(PARAKEET_CONNECTED)));
        let identity = myna_control::domain::BackendIdentity::new("myna-parakeet", "provider");
        let mut snapshot = myna_control::domain::BackendSnapshot::empty(identity);
        snapshot.set_status(
            myna_control::adapters::snap::modelctl::parse_status(status).expect("status"),
        );
        snapshot.set_device(device.map(str::to_owned));
        let request = ui
            .controller
            .begin_snapshot("myna-parakeet")
            .expect("request");
        ui.controller.complete_snapshot(request, snapshot);
        ui.rebuild_backend_page("myna-parakeet");
        let widgets = descendants(ui.backend_page.upcast_ref());
        let titled = |title: &str| {
            widgets
                .iter()
                .filter_map(|widget| widget.downcast_ref::<adw::ActionRow>())
                .filter(|row| row.title() == title)
                .map(|row| shown(&row.subtitle().unwrap_or_default()))
                .collect::<Vec<_>>()
        };
        wanted
            .iter()
            .map(|title| titled(&gettextrs::gettext(*title)))
            .collect()
    }

    #[test]
    fn the_engine_row_names_where_the_backend_says_it_runs() {
        on_gtk_thread(|| {
            let status = include_str!("../../../myna-control/tests/fixtures/snap-status.json");
            for (device, words) in [("npu", "NPU"), ("gpu", "GPU"), ("cpu", "CPU")] {
                let rows = rows_titled(status, Some(device), &["Active engine"]);
                assert_eq!(rows, [[words]]);
            }
        });
    }

    #[test]
    fn modelctls_notices_show_as_rows_with_their_words() {
        on_gtk_thread(|| {
            let (rows, built) = notice_rows(include_str!(
                "../../../myna-control/tests/fixtures/snap-status-no-model.json"
            ));
            assert!(built, "the page has its Services row");
            assert_eq!(
                rows,
                [
                    "No model for nvidia-gpu fits system requirements. Run 'myna-whisper use-engine --auto --verbose' for details"
                ]
            );
        });
    }

    #[test]
    fn a_status_without_notices_adds_no_rows() {
        on_gtk_thread(|| {
            let (rows, built) = notice_rows(include_str!(
                "../../../myna-control/tests/fixtures/snap-status.json"
            ));
            assert!(built, "the page has its Services row");
            assert!(rows.is_empty(), "{rows:?}");
        });
    }
}
