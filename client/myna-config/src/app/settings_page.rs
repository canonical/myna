use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;

use gtk::{gio, glib};
use gtk4 as gtk;
use libadwaita as adw;
use libadwaita::prelude::*;

use crate::ui;
use myna_control::domain::ClientSettingValue;
use myna_control::myna_settings::{
    DebouncedTextCommit, MynaSettingsController, PageState, PersistenceRequest, PersistenceWriter,
    Placement, SettingRow, SettingsEvent, WidgetKind, WidgetPlan, choice_display_label,
    widget_plan,
};
use myna_control::ports::ClientSettingsError;

use super::{error_page, status_page};

/// Rows placed with the active model go into `model_settings`, which the
/// Model Settings shows.
pub(crate) fn build_myna_page(
    controller: Rc<MynaSettingsController>,
    writer: PersistenceWriter,
    overlay: &adw::ToastOverlay,
    model_settings: &adw::PreferencesGroup,
) -> adw::NavigationPage {
    match controller.state() {
        PageState::Loading => status_page(
            &gettextrs::gettext("Loading Myna Settings"),
            &gettextrs::gettext("Reading the installed settings schema…"),
            "content-loading-symbolic",
        ),
        PageState::Empty => status_page(
            &gettextrs::gettext("No Myna Settings"),
            &gettextrs::gettext("The installed schema does not declare any settings."),
            "edit-clear-all-symbolic",
        ),
        PageState::Error(message) => error_page(&message),
        PageState::Ready(rows) => ready_page(controller, writer, rows, overlay, model_settings),
    }
}

enum RowBinding {
    Choice {
        row: adw::ComboRow,
        choices: Vec<String>,
        writable: bool,
        updating: Rc<Cell<bool>>,
    },
    Number {
        row: adw::SpinRow,
        writable: bool,
        updating: Rc<Cell<bool>>,
    },
    Switch {
        row: adw::SwitchRow,
        writable: bool,
        updating: Rc<Cell<bool>>,
    },
    Text {
        row: adw::EntryRow,
        key: String,
        writable: bool,
        updating: Rc<Cell<bool>>,
        commit: Rc<RefCell<DebouncedTextCommit>>,
        source: Rc<RefCell<Option<glib::SourceId>>>,
        controller: Rc<MynaSettingsController>,
        writer: PersistenceWriter,
    },
    List(Rc<crate::list_editor_ui::ListEditor>),
}

impl Drop for RowBinding {
    fn drop(&mut self) {
        if let Self::Text {
            key,
            commit,
            source,
            controller,
            writer,
            ..
        } = self
        {
            cancel_source(source);
            if let Some(value) = commit.borrow_mut().flush() {
                if let Ok(request) = controller.set(key, ClientSettingValue::Text(value)) {
                    persist_request(writer.clone(), Rc::clone(controller), request, None);
                }
            }
        }
    }
}

impl RowBinding {
    /// `pending` is deliberately not wired to sensitivity. Desensitizing a row
    /// while its own write is in flight yanks focus out of the entry the user
    /// is still typing in (and GTK warns that the `GtkText` never got a
    /// focus-out). The write is already ordered by the controller's revision
    /// gate, so nothing needed the lockout.
    fn apply(&self, value: &ClientSettingValue, _pending: bool) {
        match self {
            Self::Choice {
                row,
                choices,
                writable,
                updating,
            } => {
                updating.set(true);
                if let Some(value) = value.as_str() {
                    if let Some(index) = choices.iter().position(|choice| choice == value) {
                        row.set_selected(u32::try_from(index).unwrap_or(u32::MAX));
                    }
                }
                row.set_sensitive(*writable);
                updating.set(false);
            }
            Self::Number {
                row,
                writable,
                updating,
            } => {
                updating.set(true);
                if let Some(value) = value.as_integer() {
                    #[expect(
                        clippy::as_conversions,
                        clippy::cast_precision_loss,
                        reason = "GTK SpinRow value API takes f64"
                    )]
                    let value_f64 = value as f64;
                    row.set_value(value_f64);
                }
                row.set_sensitive(*writable);
                updating.set(false);
            }
            Self::Switch {
                row,
                writable,
                updating,
            } => {
                updating.set(true);
                if let Some(value) = value.as_bool() {
                    row.set_active(value);
                }
                row.set_sensitive(*writable);
                updating.set(false);
            }
            Self::Text {
                row,
                writable,
                updating,
                commit,
                source,
                ..
            } => {
                cancel_source(source);
                commit
                    .borrow_mut()
                    .committed(value.as_str().unwrap_or_default());
                updating.set(true);
                let text = value.as_str().unwrap_or_default();
                // Re-setting identical text still moves the cursor to the end.
                if row.text() != text {
                    row.set_text(text);
                }
                row.set_sensitive(*writable);
                updating.set(false);
            }
            Self::List(editor) => editor.apply(value.as_list().unwrap_or_default()),
        }
    }
}

/// No visible subtitle: the schema description is exposed to assistive tech
/// only, keeping the row a single line.
fn describe(row: &impl IsA<gtk::Widget>, description: &str) {
    let row = row.as_ref();
    row.update_property(&[gtk::accessible::Property::Description(description)]);
}

#[expect(
    clippy::needless_pass_by_value,
    reason = "GTK page builder receives owned controller and writer handles for signal closures"
)]
fn ready_page(
    controller: Rc<MynaSettingsController>,
    writer: PersistenceWriter,
    rows: Vec<SettingRow>,
    overlay: &adw::ToastOverlay,
    model_settings: &adw::PreferencesGroup,
) -> adw::NavigationPage {
    let page = ui::MynaPage::new();
    attach_shortcut_row(&page, overlay);
    let dictation = page.settings_group();
    let bindings = Rc::new(RefCell::new(BTreeMap::<String, RowBinding>::new()));

    for setting in rows {
        let plan = widget_plan(setting.metadata());
        let group = match plan.placement {
            Placement::Dictation => &dictation,
            Placement::ActiveModel => model_settings,
        };
        let widget_name = (plan.placement == Placement::ActiveModel)
            .then(|| crate::backend_ui::client_setting_widget_name(&plan.key));
        let key = plan.key.clone();
        let (binding, widget) =
            build_setting_row(plan, &setting, &controller, &writer, group, overlay);
        if let Some(widget) = widget {
            if let Some(name) = &widget_name {
                widget.set_widget_name(name);
            }
            group.add(&widget);
        }
        bindings.borrow_mut().insert(key, binding);
    }

    attach_sound_preview(&bindings.borrow(), overlay);
    page.connect_map({
        let bindings = Rc::clone(&bindings);
        move |_| {
            let _ = &bindings;
        }
    });
    observe_settings(&controller, &bindings, overlay);

    page.upcast()
}

fn attach_shortcut_row(page: &ui::MynaPage, overlay: &adw::ToastOverlay) {
    crate::shortcut_ui::ShortcutControl::attach(
        page.shortcut_keys(),
        page.shortcut_button(),
        overlay.clone(),
        crate::shortcut_ui::Surface::Row,
        page.in_place(),
        Box::new({
            // The row holds the button, which owns the control.
            let row = page.shortcut_row().downgrade();
            move |state, refusal| {
                if let Some(row) = row.upgrade() {
                    let subtitle = refusal
                        .map_or_else(|| crate::shortcut_ui::row_subtitle(state), str::to_owned);
                    row.set_subtitle(&myna_control::markup::escape_markup(&subtitle));
                    let command = *state == myna_control::shortcut::ShortcutState::Unsupported;
                    row.set_subtitle_selectable(command);
                    ui::narrow::set_verbatim(&row, command);
                }
            }
        }),
    );
}

fn build_setting_row(
    plan: WidgetPlan,
    setting: &SettingRow,
    controller: &Rc<MynaSettingsController>,
    writer: &PersistenceWriter,
    group: &adw::PreferencesGroup,
    overlay: &adw::ToastOverlay,
) -> (RowBinding, Option<gtk::Widget>) {
    match plan.kind {
        WidgetKind::List => (
            build_list_row(&plan, setting, controller, writer, group, overlay),
            None,
        ),
        WidgetKind::Choice => {
            let (binding, widget) = build_choice_row(plan, controller, writer);
            (binding, Some(widget))
        }
        WidgetKind::Number { minimum, maximum } => {
            let (binding, widget) =
                build_number_row(&plan, setting, minimum, maximum, controller, writer);
            (binding, Some(widget))
        }
        WidgetKind::Switch => {
            let (binding, widget) = build_switch_row(&plan, setting, controller, writer);
            (binding, Some(widget))
        }
        WidgetKind::Text => {
            let (binding, widget) = build_text_row(&plan, setting, controller, writer);
            (binding, Some(widget))
        }
    }
}

fn build_list_row(
    plan: &WidgetPlan,
    setting: &SettingRow,
    controller: &Rc<MynaSettingsController>,
    writer: &PersistenceWriter,
    group: &adw::PreferencesGroup,
    overlay: &adw::ToastOverlay,
) -> RowBinding {
    let editor = crate::list_editor_ui::ListEditor::new(
        group.clone(),
        plan,
        setting.value().as_list().unwrap_or_default(),
        overlay.clone(),
        Box::new({
            let controller = Rc::clone(controller);
            let key = plan.key.clone();
            let writer = writer.clone();
            move |values| {
                if let Ok(request) = controller.set(&key, ClientSettingValue::List(values)) {
                    persist_request(writer.clone(), Rc::clone(&controller), request, None);
                }
            }
        }),
    );
    RowBinding::List(editor)
}

fn build_choice_row(
    plan: WidgetPlan,
    controller: &Rc<MynaSettingsController>,
    writer: &PersistenceWriter,
) -> (RowBinding, gtk::Widget) {
    let display_labels: Vec<_> = plan
        .choices
        .iter()
        .map(|choice| choice_display_label(choice))
        .collect();
    let labels: Vec<&str> = display_labels.iter().map(String::as_str).collect();
    let model = gtk::StringList::new(&labels);
    let row = adw::ComboRow::builder()
        .title(&plan.title)
        .model(&model)
        .sensitive(plan.writable)
        .build();
    describe(&row, &plan.description);
    if let Some(index) = controller
        .shown_value(&plan.key)
        .as_ref()
        .and_then(ClientSettingValue::as_str)
        .and_then(|value| plan.choices.iter().position(|choice| choice == value))
    {
        row.set_selected(u32::try_from(index).unwrap_or(u32::MAX));
    }
    show_note(&row, controller.note(&plan.key));
    let updating = Rc::new(Cell::new(false));
    row.connect_selected_notify({
        let controller = Rc::clone(controller);
        let key = plan.key.clone();
        let choices = plan.choices.clone();
        let updating = Rc::clone(&updating);
        let writer = writer.clone();
        move |row| {
            if !updating.get()
                && let Some(value) = usize::try_from(row.selected())
                    .ok()
                    .and_then(|i| choices.get(i))
                && let Ok(request) = controller.set(&key, ClientSettingValue::Choice(value.clone()))
            {
                persist_request(writer.clone(), Rc::clone(&controller), request, None);
            }
        }
    });
    let widget = row.clone().upcast();
    (
        RowBinding::Choice {
            row,
            choices: plan.choices,
            writable: plan.writable,
            updating,
        },
        widget,
    )
}

/// The line under a choice that will not do what it says.
fn show_note(row: &adw::ComboRow, note: Option<String>) {
    row.set_subtitle(&myna_control::markup::escape_markup(
        &note.unwrap_or_default(),
    ));
}

fn build_number_row(
    plan: &WidgetPlan,
    setting: &SettingRow,
    minimum: i64,
    maximum: i64,
    controller: &Rc<MynaSettingsController>,
    writer: &PersistenceWriter,
) -> (RowBinding, gtk::Widget) {
    #[expect(
        clippy::as_conversions,
        clippy::cast_precision_loss,
        reason = "GTK SpinRow bounds and value APIs take f64"
    )]
    let (min_f64, max_f64, initial_f64) = (
        minimum as f64,
        maximum as f64,
        setting.value().as_integer().unwrap_or(minimum) as f64,
    );
    let row = adw::SpinRow::with_range(min_f64, max_f64, 1.0);
    row.set_title(&plan.title);
    row.set_sensitive(plan.writable);
    row.set_value(initial_f64);
    describe(&row, &plan.description);
    let updating = Rc::new(Cell::new(false));
    row.connect_value_notify({
        let controller = Rc::clone(controller);
        let key = plan.key.clone();
        let updating = Rc::clone(&updating);
        let writer = writer.clone();
        move |row| {
            if updating.get() {
                return;
            }
            #[expect(
                clippy::as_conversions,
                clippy::cast_possible_truncation,
                reason = "GTK SpinRow f64 rounded to integer setting"
            )]
            let value = row.value().round() as i64;
            if let Ok(request) = controller.set(&key, ClientSettingValue::Integer(value)) {
                persist_request(writer.clone(), Rc::clone(&controller), request, None);
            }
        }
    });
    let widget = row.clone().upcast();
    (
        RowBinding::Number {
            row,
            writable: plan.writable,
            updating,
        },
        widget,
    )
}

fn build_switch_row(
    plan: &WidgetPlan,
    setting: &SettingRow,
    controller: &Rc<MynaSettingsController>,
    writer: &PersistenceWriter,
) -> (RowBinding, gtk::Widget) {
    let row = adw::SwitchRow::builder()
        .title(&plan.title)
        .active(setting.value().as_bool().unwrap_or_default())
        .sensitive(plan.writable)
        .build();
    describe(&row, &plan.description);
    let updating = Rc::new(Cell::new(false));
    row.connect_active_notify({
        let controller = Rc::clone(controller);
        let key = plan.key.clone();
        let updating = Rc::clone(&updating);
        let writer = writer.clone();
        move |row| {
            if updating.get() {
                return;
            }
            if let Ok(request) = controller.set(&key, ClientSettingValue::Boolean(row.is_active()))
            {
                persist_request(writer.clone(), Rc::clone(&controller), request, None);
            }
        }
    });
    let widget = row.clone().upcast();
    (
        RowBinding::Switch {
            row,
            writable: plan.writable,
            updating,
        },
        widget,
    )
}

fn build_text_row(
    plan: &WidgetPlan,
    setting: &SettingRow,
    controller: &Rc<MynaSettingsController>,
    writer: &PersistenceWriter,
) -> (RowBinding, gtk::Widget) {
    let row = adw::EntryRow::builder()
        .title(&plan.title)
        .text(setting.value().as_str().unwrap_or_default())
        .sensitive(plan.writable)
        .show_apply_button(true)
        .build();
    describe(&row, &plan.description);
    let updating = Rc::new(Cell::new(false));
    let commit = Rc::new(RefCell::new(DebouncedTextCommit::new(
        setting.value().as_str().unwrap_or_default(),
    )));
    let source = Rc::new(RefCell::new(None));
    row.connect_changed({
        let controller = Rc::clone(controller);
        let key = plan.key.clone();
        let updating = Rc::clone(&updating);
        let commit = Rc::clone(&commit);
        let source = Rc::clone(&source);
        let writer = writer.clone();
        move |changed_row| {
            if updating.get() {
                return;
            }
            cancel_source(&source);
            let Some(revision) = commit.borrow_mut().changed(changed_row.text().as_str()) else {
                return;
            };
            let controller = Rc::clone(&controller);
            let key = key.clone();
            let commit = Rc::clone(&commit);
            let source_slot = Rc::clone(&source);
            let writer = writer.clone();
            let hold = gio::Application::default().map(|application| application.hold());
            *source.borrow_mut() = Some(glib::timeout_add_local_once(
                std::time::Duration::from_millis(250),
                move || {
                    source_slot.borrow_mut().take();
                    let Some(value) = commit.borrow_mut().take(revision) else {
                        return;
                    };
                    if let Ok(request) = controller.set(&key, ClientSettingValue::Text(value)) {
                        persist_request(writer, controller, request, hold);
                    }
                },
            ));
        }
    });
    row.connect_apply({
        let controller = Rc::clone(controller);
        let key = plan.key.clone();
        let updating = Rc::clone(&updating);
        let commit = Rc::clone(&commit);
        let source = Rc::clone(&source);
        let writer = writer.clone();
        move |row| {
            if updating.get() {
                return;
            }
            cancel_source(&source);
            let value = row.text().to_string();
            let Some(value) = commit.borrow_mut().apply(&value) else {
                return;
            };
            if let Ok(request) = controller.set(&key, ClientSettingValue::Text(value)) {
                persist_request(writer.clone(), Rc::clone(&controller), request, None);
            }
        }
    });
    let widget = row.clone().upcast();
    (
        RowBinding::Text {
            row,
            key: plan.key.clone(),
            writable: plan.writable,
            updating,
            commit,
            source,
            controller: Rc::clone(controller),
            writer: writer.clone(),
        },
        widget,
    )
}

fn observe_settings(
    controller: &Rc<MynaSettingsController>,
    bindings: &Rc<RefCell<BTreeMap<String, RowBinding>>>,
    overlay: &adw::ToastOverlay,
) {
    controller.observe({
        let bindings = Rc::downgrade(bindings);
        let overlay = overlay.downgrade();
        let observed_controller = Rc::downgrade(controller);
        move |event| {
            let Some(bindings) = bindings.upgrade() else {
                return;
            };
            match event {
                SettingsEvent::RowChanged {
                    key,
                    value,
                    pending,
                } => {
                    if let Some(binding) = bindings.borrow().get(&key) {
                        binding.apply(&value, pending);
                        if let RowBinding::Choice { row, .. } = binding
                            && let Some(controller) = observed_controller.upgrade()
                        {
                            show_note(row, controller.note(&key));
                        }
                    }
                }
                SettingsEvent::SaveFailed { key, detail } => {
                    if let Some(overlay) = overlay.upgrade() {
                        overlay.add_toast(ui::error_toast(&format!(
                            "{}: {detail}",
                            gettextrs::gettext("Could not save the setting")
                        )));
                    }
                    if let Some(binding) = bindings.borrow().get(&key)
                        && let Some(controller) = observed_controller.upgrade()
                        && let Some(shown) = controller.shown_value(&key)
                    {
                        binding.apply(&shown, false);
                    }
                }
            }
        }
    });
}

/// The Sound style row's Preview button: the daemon plays the selected set,
/// start, stop and error. Insensitive while the Sounds switch is off, as a
/// session would be silent too.
fn attach_sound_preview(bindings: &BTreeMap<String, RowBinding>, overlay: &adw::ToastOverlay) {
    let Some(RowBinding::Choice { row, choices, .. }) =
        bindings.get(myna_settings::settings::KEY_SOUND_SET)
    else {
        return;
    };
    let button = gtk::Button::builder()
        .icon_name("media-playback-start-symbolic")
        .tooltip_text(gettextrs::gettext("Preview"))
        .valign(gtk::Align::Center)
        .css_classes(["flat"])
        .build();
    button.update_property(&[gtk::accessible::Property::Label(&gettextrs::gettext(
        "Preview sound style",
    ))]);
    if let Some(RowBinding::Switch { row: sounds, .. }) =
        bindings.get(myna_settings::settings::KEY_SOUNDS)
    {
        sounds
            .bind_property("active", &button, "sensitive")
            .sync_create()
            .build();
    }
    button.connect_clicked({
        let row = row.downgrade();
        let choices = choices.clone();
        let overlay = overlay.downgrade();
        move |_| {
            let Some(set) = row.upgrade().and_then(|row| {
                usize::try_from(row.selected())
                    .ok()
                    .and_then(|i| choices.get(i))
                    .cloned()
            }) else {
                return;
            };
            let overlay = overlay.clone();
            myna_control::sound_preview::request(&set, move |refusal| {
                let Some(refusal) = refusal else {
                    return;
                };
                if let myna_control::sound_preview::PreviewRefusal::Failed(detail) = &refusal {
                    glib::g_warning!(crate::LOG_DOMAIN, "sound preview failed: {detail}");
                }
                if let Some(overlay) = overlay.upgrade() {
                    overlay.add_toast(ui::error_toast(&refusal.message()));
                }
            });
        }
    });
    row.add_suffix(&button);
}

fn cancel_source(source: &RefCell<Option<glib::SourceId>>) {
    if let Some(source) = source.borrow_mut().take() {
        source.remove();
    }
}

#[expect(
    clippy::needless_pass_by_value,
    reason = "async persistence helper takes owned PersistenceWriter handle"
)]
fn persist_request(
    writer: PersistenceWriter,
    controller: Rc<MynaSettingsController>,
    request: PersistenceRequest,
    hold: Option<gio::ApplicationHoldGuard>,
) {
    let hold = hold.or_else(|| gio::Application::default().map(|application| application.hold()));
    let job = writer.submit(request.clone());
    glib::spawn_future_local(async move {
        let result = match job {
            Ok(job) => gio::spawn_blocking(move || job.wait())
                .await
                .unwrap_or_else(|_| {
                    Err(ClientSettingsError::StoreUnavailable {
                        message: "the settings persistence worker terminated unexpectedly".into(),
                    })
                }),
            Err(error) => Err(error),
        };
        controller.complete(request, result);
        drop(hold);
    });
}
