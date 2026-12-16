use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;

use gtk::glib;
use gtk4 as gtk;
use libadwaita as adw;
use libadwaita::prelude::*;

use crate::APP_ID;
use crate::adapters::client_settings::GioClientSettings;
use crate::domain::ClientSettingValue;
use crate::myna_settings::{
    DebouncedTextCommit, MynaSettingsController, PageState, PersistenceRequest, PersistenceWriter,
    Placement, SettingRow, SettingsEvent, WidgetKind, choice_display_label, widget_plan,
};
use crate::onboarding::needs_onboarding;
use crate::ports::{ClientSettings, ClientSettingsError};
use crate::ui;

const ICON_RESOURCES: &str = "/com/canonical/Myna/Config/icons";
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AppearancePolicy {
    pub reduced_motion: bool,
    pub high_contrast: bool,
}

pub const fn appearance_policy(animations_enabled: bool, high_contrast: bool) -> AppearancePolicy {
    AppearancePolicy {
        reduced_motion: !animations_enabled,
        high_contrast,
    }
}

pub fn run() -> glib::ExitCode {
    run_with(&[])
}

/// Run, with `files` to transcribe as the file manager's Open With sends them.
pub fn run_with(files: &[String]) -> glib::ExitCode {
    ui::register_resources();
    // libadwaita replaces the GTK theme name as it starts; keep the desktop's.
    if gtk::init().is_ok() {
        crate::platform::appearance::remember_startup_theme();
    }
    let application = new_application(APP_ID);
    application.connect_activate(build_window);
    application.connect_open(|application, files, _| {
        crate::transcribe_ui::open(files);
        application.activate();
    });
    let program = std::env::args().next().unwrap_or_default();
    let args: Vec<&str> = std::iter::once(program.as_str())
        .chain(files.iter().map(String::as_str))
        .collect();
    application.run_with_args(&args)
}

fn new_application(application_id: &str) -> adw::Application {
    let application = adw::Application::builder()
        .application_id(application_id)
        .flags(gio::ApplicationFlags::HANDLES_OPEN)
        .build();
    application.set_accels_for_action("window.close", &["<Control>w"]);
    // `Application::quit` destroys windows without their close requests,
    // which is where an in-flight operation is abandoned.
    let quit = gio::ActionEntry::builder("quit")
        .activate(|application: &adw::Application, _, _| {
            for window in application.windows() {
                window.close();
            }
        })
        .build();
    let about = gio::ActionEntry::builder("about")
        .activate(|application: &adw::Application, _, _| present_about(application))
        .build();
    application.add_action_entries([quit, about]);
    application.set_accels_for_action("app.quit", &["<Control>q"]);
    application.set_accels_for_action("win.refresh", &["<Control>r"]);
    application
}

fn present_about(application: &adw::Application) {
    let dialog = adw::AboutDialog::builder()
        .application_name(gettextrs::gettext("Myna Settings"))
        .application_icon(APP_ID)
        .developer_name("Canonical")
        .version(env!("MYNA_VERSION"))
        .website("https://github.com/canonical/myna")
        .copyright("© 2025-2026 Canonical Ltd.")
        .license_type(gtk::License::Agpl30)
        // Translators: your name, one translator per line.
        .translator_credits(gettextrs::gettext("translator-credits"))
        .build();
    dialog.present(application.active_window().as_ref());
}

/// Read the machine once, then open either the onboarding wizard or the
/// settings window. The read is the same two snapd reads a startup refresh
/// already budgets for (`/v2/snaps`, `/v2/connections`), and the wizard is
/// handed the result rather than repeating it.
fn build_window(application: &adw::Application) {
    ui::register_resources();
    if let Some(window) = application.active_window() {
        window.present();
        return;
    }

    gtk::Window::set_default_icon_name(APP_ID);
    let application = application.clone();
    // Nothing is on screen while the machine is read, and a GApplication with
    // no window and no held use count quits the moment `activate` returns.
    let hold = application.hold();
    glib::spawn_future_local(async move {
        let runner: std::sync::Arc<dyn crate::command::CommandRunner> =
            std::sync::Arc::new(crate::command::GioCommandRunner);
        let snapd = std::sync::Arc::new(crate::adapters::snapd_client::UnixSocketSnapdClient::new());
        let repository: Rc<dyn crate::ports::BackendRepository> =
            Rc::new(crate::adapters::snap_backend::SnapBackendRepository::new(
                std::sync::Arc::clone(&runner),
                snapd,
            ));
        let configurator: Rc<dyn crate::ports::SystemConfigurator> =
            Rc::new(crate::adapters::system_configurator::PkexecSystemConfigurator::new(runner));
        let desktop = crate::platform::Platform::current().components();
        let components = crate::onboarding_ui::assess_machine(
            repository.as_ref(),
            configurator.as_ref(),
            desktop.as_ref(),
        )
        .await;
        if needs_onboarding(&components) {
            crate::onboarding_ui::OnboardingUi::present_with_ports(
                &application,
                components,
                repository,
                configurator,
                desktop,
                open_client_settings(),
                || {
                    myna_core::locale::preferred_languages(
                        &myna_settings::locale::SystemLocale::default(),
                    )
                },
                crate::onboarding_ui::Opener::FirstRun,
            );
        } else {
            build_settings_window(&application, crate::onboarding::Waiting::of(&components));
        }
        drop(hold);
    });
}

fn open_client_settings() -> Option<Rc<dyn ClientSettings>> {
    GioClientSettings::open().ok().map(|settings| {
        let settings: Rc<dyn ClientSettings> = Rc::new(settings);
        settings
    })
}

/// The settings window; `waiting` says what a log out would still finish.
#[expect(
    clippy::too_many_lines,
    reason = "pre-existing long function; tracked for burn-down in split-config-monoliths-and-tighten-layering"
)]
pub(crate) fn build_settings_window(
    application: &adw::Application,
    waiting: Option<crate::onboarding::Waiting>,
) {
    let window = ui::MainWindow::new(application);
    show_waiting(&window, waiting);
    let general_nav = window.general_nav();
    // The model's settings: a page pushed over the Dictation tab from a
    // setup's model, holding the shown backend's page.
    let backend_slot = adw::Bin::new();
    let model_page =
        crate::processing_ui::subpage(&gettextrs::gettext("Model Settings"), &backend_slot);
    let diagnostics_nav = window.diagnostics_nav();
    let view_stack = window.view_stack();
    let overlay = window.overlay();

    general_nav.replace(&[status_page(
        &gettextrs::gettext("Loading Myna Settings"),
        &gettextrs::gettext("Reading the installed settings schema…"),
        "content-loading-symbolic",
    )]);
    backend_slot.set_child(Some(&status_page(
        &gettextrs::gettext("Model"),
        &gettextrs::gettext("Model details appear once Myna finds your models."),
        "content-loading-symbolic",
    )));
    let diagnostics_page = status_page(
        &gettextrs::gettext("About and Diagnostics"),
        &gettextrs::gettext("Diagnostics appear once Myna finds your models."),
        "dialog-information-symbolic",
    );
    diagnostics_nav.replace(std::slice::from_ref(&diagnostics_page));
    install_appearance_policy(window.upcast_ref());
    window.present();
    let transcribe_store = GioClientSettings::open()
        .ok()
        .map(|settings| settings.gio().clone());
    crate::transcribe_ui::install(window.upcast_ref(), &overlay, transcribe_store);

    glib::idle_add_local_once(glib::clone!(
        #[weak]
        general_nav,
        #[weak]
        backend_slot,
        #[strong]
        model_page,
        #[weak]
        diagnostics_nav,
        #[weak]
        view_stack,
        #[weak]
        overlay,
        #[strong]
        diagnostics_page,
        #[weak]
        window,
        move || {
            let (myna_page, general_settings) = match GioClientSettings::open() {
                Ok(settings) => {
                    let writer = PersistenceWriter::spawn(GioClientSettings::open);
                    let settings: Rc<dyn ClientSettings> = Rc::new(settings);
                    let controller = MynaSettingsController::load(settings);
                    let spoken_language = crate::backend_ui::spoken_language_group();
                    let page =
                        build_myna_page(Rc::clone(&controller), writer, &overlay, &spoken_language);
                    let general = crate::backend_ui::GeneralSettings {
                        spoken_language,
                        controller,
                    };
                    (page, Some(general))
                }
                Err(error) => (error_page(&error.to_string()), None),
            };
            general_nav.replace(std::slice::from_ref(&myna_page));
            let snapd_client =
                std::sync::Arc::new(crate::adapters::snapd_client::UnixSocketSnapdClient::new());
            let snapd_observer: std::sync::Arc<dyn crate::ports::SnapdObserver> =
                std::sync::Arc::<crate::adapters::snapd_client::UnixSocketSnapdClient>::clone(
                    &snapd_client,
                );
            let runner: std::sync::Arc<dyn crate::command::CommandRunner> =
                std::sync::Arc::new(crate::command::GioCommandRunner);
            let configurator: Rc<dyn crate::ports::SystemConfigurator> = Rc::new(
                crate::adapters::system_configurator::PkexecSystemConfigurator::new(
                    std::sync::Arc::clone(&runner),
                ),
            );
            let general = myna_page.clone().downcast::<ui::MynaPage>().ok();
            let processing =
                GioClientSettings::open()
                    .ok()
                    .zip(general.as_ref())
                    .map(|(settings, general)| {
                        let processing = crate::processing_ui::ProcessingUi::install(
                            &general_nav,
                            &general.preferences_page(),
                            &overlay,
                            settings.gio().clone(),
                        );
                        processing
                            .set_ports(std::sync::Arc::clone(&snapd_observer), Rc::clone(&configurator));
                        crate::past_dictations_ui::install(
                            &processing,
                            &general.preferences_page(),
                        );
                        processing
                    });
            if let Some(processing) = &processing {
                crate::kind_tabs::install(
                    processing,
                    &window.captions_nav(),
                    myna_graphs::graphs::Kind::Captions,
                );
                crate::kind_tabs::install(
                    processing,
                    &window.transcribe_nav(),
                    myna_graphs::graphs::Kind::File,
                );
                // Holds the page: nothing else does while it is not pushed.
                // It opens over the setup that asked, on that setup's tab.
                let (home, page) = (general_nav.downgrade(), model_page.clone());
                processing.set_open_model(move |title, from| {
                    let Some(home) = home.upgrade() else {
                        return;
                    };
                    let nav = from
                        .ancestor(adw::NavigationView::static_type())
                        .and_downcast::<adw::NavigationView>()
                        .unwrap_or(home);
                    page.set_title(title);
                    let held = page
                        .ancestor(adw::NavigationView::static_type())
                        .and_downcast::<adw::NavigationView>();
                    match held {
                        Some(held) if held == nav => {
                            nav.pop_to_page(&page);
                            return;
                        }
                        Some(held) => {
                            held.pop_to_page(&page);
                            held.pop();
                        }
                        None => {}
                    }
                    nav.push(&page);
                });
                let processing = Rc::downgrade(processing);
                window.connect_is_active_notify(move |window| {
                    if let Some(processing) = processing.upgrade().filter(|_| window.is_active()) {
                        processing.rediscover();
                    }
                });
            }

            let store = GioClientSettings::open()
                .ok()
                .map(|settings| settings.gio().clone());
            let backend_window: Rc<std::cell::OnceCell<std::rc::Weak<crate::backend_ui::BackendUi>>> =
                Rc::default();
            let repository: Rc<dyn crate::ports::BackendRepository> = Rc::new(
                crate::adapters::snap_backend::SnapBackendRepository::new(runner, snapd_client)
                    .preferring({
                        let backend_window = Rc::clone(&backend_window);
                        move || backend_window.get()?.upgrade()?.myna_model()
                    }),
            );
            let ui = crate::backend_ui::BackendUi::install_with_ports(
                repository,
                configurator,
                &view_stack,
                &backend_slot,
                &diagnostics_nav,
                &overlay,
                general_settings,
                diagnostics_page,
            );
            ui.set_host_ports(store, snapd_observer, Rc::new(open_client_settings));
            drop(backend_window.set(Rc::downgrade(&ui)));
            ui.read_preferred_languages(|| {
                myna_core::locale::preferred_languages(
                    &myna_settings::locale::SystemLocale::default(),
                )
            });
            ui.install_window_actions(&window);
            ui.warn_version_skew_on(window.version_banner());
            model_page.connect_shown({
                let ui = Rc::downgrade(&ui);
                move |_| {
                    if let Some(ui) = ui.upgrade() {
                        ui.set_backend_shown(true);
                    }
                }
            });
            model_page.connect_hidden({
                let ui = Rc::downgrade(&ui);
                move |_| {
                    if let Some(ui) = ui.upgrade() {
                        ui.set_backend_shown(false);
                    }
                }
            });
            if let Some(processing) = &processing {
                let hub = Rc::downgrade(&ui);
                processing.set_model_hub(hub);
                ui.on_models_changed({
                    let processing = Rc::downgrade(processing);
                    move || {
                        if let Some(processing) = processing.upgrade() {
                            processing.models_changed();
                        }
                    }
                });
            }
            window.connect_close_request(move |_| {
                ui.shutdown();
                // The tab lives as long as the window.
                let _ = &processing;
                glib::Propagation::Proceed
            });
        }
    ));
}

/// The banner that asks for a log out while something waits for it.
fn show_waiting(window: &ui::MainWindow, waiting: Option<crate::onboarding::Waiting>) {
    let banner = window.relogin_banner();
    if let Some(waiting) = waiting {
        banner.set_title(&waiting.headline());
        banner.set_revealed(true);
    }
    let log_out = gio::SimpleAction::new("log-out", None);
    log_out.connect_activate({
        let overlay = window.overlay();
        move |_, _| crate::onboarding_ui::log_out(&overlay)
    });
    window.add_action(&log_out);
}

fn current_appearance_policy() -> AppearancePolicy {
    let readings = crate::platform::Platform::current().appearance().read();
    appearance_policy(!readings.reduced_motion, readings.high_contrast)
}

fn apply_appearance_policy(window: &gtk::Widget) {
    let policy = current_appearance_policy();
    adw::StyleManager::default()
        .set_color_scheme(crate::platform::Platform::current().color_scheme());
    if policy.reduced_motion {
        window.add_css_class("reduced-motion");
    } else {
        window.remove_css_class("reduced-motion");
    }
    if policy.high_contrast {
        window.add_css_class("high-contrast");
    } else {
        window.remove_css_class("high-contrast");
    }
}

pub(crate) fn install_appearance_policy(window: &gtk::Widget) {
    let provider = gtk::CssProvider::new();
    provider.load_from_resource("/com/canonical/Myna/Config/ui/appearance.css");
    let display = WidgetExt::display(window);
    gtk::style_context_add_provider_for_display(
        &display,
        &provider,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
    if gtk::check_version(4, 16, 0).is_none() {
        let modern = gtk::CssProvider::new();
        modern.load_from_resource("/com/canonical/Myna/Config/ui/appearance-gtk416.css");
        gtk::style_context_add_provider_for_display(
            &display,
            &modern,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1,
        );
    }
    // The application id's resource path covers this only under that id, and
    // the probes run under others.
    let icons = gtk::IconTheme::for_display(&display);
    if !icons
        .resource_path()
        .iter()
        .any(|path| path == ICON_RESOURCES)
    {
        icons.add_resource_path(ICON_RESOURCES);
    }
    apply_appearance_policy(window);
    let subscription = crate::platform::Platform::current()
        .appearance()
        .watch(Box::new(glib::clone!(
            #[weak]
            window,
            move |_| apply_appearance_policy(&window)
        )));
    let subscription = RefCell::new(Some(subscription));
    window.connect_destroy(move |_| drop(subscription.borrow_mut().take()));
}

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

fn status_page(title: &str, description: &str, icon: &str) -> adw::NavigationPage {
    let page = ui::StatusPage::new();
    page.set_status(title, description, icon);
    page.upcast()
}

/// The page in place of settings that could not load: a plain sentence, the
/// raw error under Details and in the log.
fn error_page(detail: &str) -> adw::NavigationPage {
    glib::g_warning!(crate::LOG_DOMAIN, "settings unavailable: {detail}");
    let page = ui::StatusPage::new();
    page.set_status(
        &gettextrs::gettext("Myna Settings Unavailable"),
        &gettextrs::gettext("Myna Settings could not start."),
        "dialog-error-symbolic",
    );
    page.set_details(detail);
    page.upcast()
}

#[derive(Clone)]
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
    clippy::too_many_lines,
    reason = "pre-existing long function; tracked for burn-down in split-config-monoliths-and-tighten-layering"
)]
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
                    row.set_subtitle(&crate::markup::escape_markup(&subtitle));
                    let command = *state == crate::shortcut::ShortcutState::Unsupported;
                    row.set_subtitle_selectable(command);
                    ui::narrow::set_verbatim(&row, command);
                }
            }
        }),
    );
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
        let add = |row: &gtk::Widget| {
            if let Some(name) = &widget_name {
                row.set_widget_name(name);
            }
            group.add(row);
        };
        match plan.kind {
            WidgetKind::List => {
                let editor = crate::list_editor_ui::ListEditor::new(
                    group.clone(),
                    &plan,
                    setting.value().as_list().unwrap_or_default(),
                    overlay.clone(),
                    Box::new({
                        let controller = Rc::clone(&controller);
                        let key = plan.key.clone();
                        let writer = writer.clone();
                        move |values| {
                            if let Ok(request) =
                                controller.set(&key, ClientSettingValue::List(values))
                            {
                                persist_request(
                                    writer.clone(),
                                    Rc::clone(&controller),
                                    request,
                                    None,
                                );
                            }
                        }
                    }),
                );
                bindings
                    .borrow_mut()
                    .insert(plan.key.clone(), RowBinding::List(editor));
            }
            WidgetKind::Choice => {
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
                let updating = Rc::new(Cell::new(false));
                row.connect_selected_notify({
                    let controller = Rc::clone(&controller);
                    let key = plan.key.clone();
                    let choices = plan.choices.clone();
                    let updating = Rc::clone(&updating);
                    let writer = writer.clone();
                    move |row| {
                        if !updating.get() {
                            if let Some(value) = usize::try_from(row.selected())
                                .ok()
                                .and_then(|i| choices.get(i))
                            {
                                if let Ok(request) =
                                    controller.set(&key, ClientSettingValue::Choice(value.clone()))
                                {
                                    persist_request(
                                        writer.clone(),
                                        Rc::clone(&controller),
                                        request,
                                        None,
                                    );
                                }
                            }
                        }
                    }
                });
                bindings.borrow_mut().insert(
                    plan.key.clone(),
                    RowBinding::Choice {
                        row: row.clone(),
                        choices: plan.choices,
                        writable: plan.writable,
                        updating,
                    },
                );
                add(row.upcast_ref());
            }
            WidgetKind::Number { minimum, maximum } => {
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
                    let controller = Rc::clone(&controller);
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
                        if let Ok(request) =
                            controller.set(&key, ClientSettingValue::Integer(value))
                        {
                            persist_request(writer.clone(), Rc::clone(&controller), request, None);
                        }
                    }
                });
                bindings.borrow_mut().insert(
                    plan.key.clone(),
                    RowBinding::Number {
                        row: row.clone(),
                        writable: plan.writable,
                        updating,
                    },
                );
                add(row.upcast_ref());
            }
            WidgetKind::Switch => {
                let row = adw::SwitchRow::builder()
                    .title(&plan.title)
                    .active(setting.value().as_bool().unwrap_or_default())
                    .sensitive(plan.writable)
                    .build();
                describe(&row, &plan.description);
                let updating = Rc::new(Cell::new(false));
                row.connect_active_notify({
                    let controller = Rc::clone(&controller);
                    let key = plan.key.clone();
                    let updating = Rc::clone(&updating);
                    let writer = writer.clone();
                    move |row| {
                        if updating.get() {
                            return;
                        }
                        if let Ok(request) =
                            controller.set(&key, ClientSettingValue::Boolean(row.is_active()))
                        {
                            persist_request(writer.clone(), Rc::clone(&controller), request, None);
                        }
                    }
                });
                bindings.borrow_mut().insert(
                    plan.key.clone(),
                    RowBinding::Switch {
                        row: row.clone(),
                        writable: plan.writable,
                        updating,
                    },
                );
                add(row.upcast_ref());
            }
            WidgetKind::Text => {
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
                    let controller = Rc::clone(&controller);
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
                        let Some(revision) =
                            commit.borrow_mut().changed(changed_row.text().as_str())
                        else {
                            return;
                        };
                        let controller = Rc::clone(&controller);
                        let key = key.clone();
                        let commit = Rc::clone(&commit);
                        let source_slot = Rc::clone(&source);
                        let writer = writer.clone();
                        let hold =
                            gio::Application::default().map(|application| application.hold());
                        *source.borrow_mut() = Some(glib::timeout_add_local_once(
                            std::time::Duration::from_millis(250),
                            move || {
                                source_slot.borrow_mut().take();
                                let Some(value) = commit.borrow_mut().take(revision) else {
                                    return;
                                };
                                if let Ok(request) =
                                    controller.set(&key, ClientSettingValue::Text(value))
                                {
                                    persist_request(writer, controller, request, hold);
                                }
                            },
                        ));
                    }
                });
                row.connect_apply({
                    let controller = Rc::clone(&controller);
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
                bindings.borrow_mut().insert(
                    plan.key.clone(),
                    RowBinding::Text {
                        row: row.clone(),
                        key: plan.key.clone(),
                        writable: plan.writable,
                        updating,
                        commit,
                        source,
                        controller: Rc::clone(&controller),
                        writer: writer.clone(),
                    },
                );
                add(row.upcast_ref());
            }
        }
    }
    attach_sound_preview(&bindings.borrow(), overlay);
    page.connect_map({
        let bindings = Rc::clone(&bindings);
        move |_| {
            let _ = &bindings;
        }
    });

    controller.observe({
        let bindings = Rc::downgrade(&bindings);
        let overlay = overlay.downgrade();
        let observed_controller = Rc::downgrade(&controller);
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
                    }
                }
                SettingsEvent::SaveFailed { key, detail } => {
                    if let Some(overlay) = overlay.upgrade() {
                        overlay.add_toast(adw::Toast::new(&format!(
                            "{}: {detail}",
                            gettextrs::gettext("Could not save the setting")
                        )));
                    }
                    if let Some(binding) = bindings.borrow().get(&key) {
                        if let Some(controller) = observed_controller.upgrade() {
                            if let Some(shown) = controller.shown_value(&key) {
                                binding.apply(&shown, false);
                            }
                        }
                    }
                }
            }
        }
    });

    page.upcast()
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
            crate::sound_preview::request(&set, move |refusal| {
                let Some(refusal) = refusal else {
                    return;
                };
                if let crate::sound_preview::PreviewRefusal::Failed(detail) = &refusal {
                    glib::g_warning!(crate::LOG_DOMAIN, "sound preview failed: {detail}");
                }
                if let Some(overlay) = overlay.upgrade() {
                    overlay.add_toast(adw::Toast::new(&refusal.message()));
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::onboarding::Waiting;
    use crate::ui::on_gtk_thread;

    #[test]
    fn the_log_out_banner_reads_the_short_headline_not_the_whole_sentence() {
        on_gtk_thread(|| {
            ui::register_resources();
            let app = adw::Application::builder()
                .application_id("com.canonical.Myna.ConfigBannerTest")
                .build();
            let window = ui::MainWindow::new(&app);
            let waiting = Waiting {
                typing: false,
                indicator: true,
            };
            show_waiting(&window, Some(waiting));
            let banner = window.relogin_banner();
            assert!(banner.is_revealed());
            assert_eq!(banner.title(), waiting.headline());
            assert_ne!(banner.title(), waiting.sentence());
        });
    }
}
