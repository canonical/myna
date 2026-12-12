//! The confined Settings app (`--features confined`): the myna snap's
//! `myna.settings` app.
//!
//! It edits the snap-private settings store and installs the speech model
//! through the provider's model RPC. It never runs `snap`, `snapctl` or
//! `pkexec` and never opens snapd's socket: snap management stays in the
//! Myna Settings deb. What it does ship is the window, the Dictation page
//! and the settings rows the deb uses, plus the model card, so the two
//! builds cannot drift on the settings they edit.
//!
//! The desktop is generic: the confined app cannot reach the host's
//! keyboard-shortcut store, and the shortcut is the daemon's portal (#123),
//! shown read-only here.

use std::cell::RefCell;
use std::rc::Rc;

use gtk::gio;
use gtk::glib;
use gtk4 as gtk;
use libadwaita as adw;
use libadwaita::prelude::*;
use myna_platform::Profile;

use crate::adapters::client_settings::GioClientSettings;
use crate::adapters::provider_rpc::ProviderRpc;
use crate::app;
use crate::command::CancellationToken;
use crate::myna_settings::{MynaSettingsController, PageState, PersistenceWriter};
use crate::platform::Platform;
use crate::ports::{ClientSettings, ModelProvider};
use crate::ui;
use crate::{APP_ID, ICON_NAME};

mod model_card;

use model_card::ModelCard;

const USAGE: &str = "\
Usage: myna-settings [OPTION]

Dictation settings and the speech model, confined to the Myna snap.

  --version      print the version and exit
  -h, --help     print this help and exit";

/// Run the confined app for a parsed command line. `--apply-plan` and
/// `--set-up` are the deb's privileged executor and do not exist here.
pub fn main(args: Vec<String>) -> glib::ExitCode {
    match crate::parse_args(args) {
        Ok(crate::Command::Launch | crate::Command::Open(_)) => run(),
        Ok(crate::Command::PrintHelp) => {
            println!("{USAGE}");
            glib::ExitCode::SUCCESS
        }
        Ok(crate::Command::PrintVersion) => {
            println!("myna-settings {}", env!("MYNA_VERSION"));
            glib::ExitCode::SUCCESS
        }
        Ok(crate::Command::ApplyPlan(_) | crate::Command::SetUp(_)) => {
            eprintln!("myna-settings: privileged plans are not part of this build");
            glib::ExitCode::FAILURE
        }
        Err(message) => {
            eprintln!("{message}");
            glib::ExitCode::FAILURE
        }
    }
}

fn run() -> glib::ExitCode {
    ui::register_resources();
    // libadwaita replaces the GTK theme name as it starts; keep the desktop's.
    if gtk::init().is_ok() {
        crate::platform::appearance::remember_startup_theme();
    }
    let application = new_application();
    application.connect_activate(build_window);
    application.run()
}

fn new_application() -> adw::Application {
    let application = adw::Application::builder().application_id(APP_ID).build();
    application.set_accels_for_action("window.close", &["<Control>w"]);
    application.set_accels_for_action("app.quit", &["<Control>q"]);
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
    application
}

fn present_about(application: &adw::Application) {
    let dialog = adw::AboutDialog::builder()
        .application_name(gettextrs::gettext("Myna Settings"))
        .application_icon(ICON_NAME)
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

fn build_window(application: &adw::Application) {
    ui::register_resources();
    if let Some(window) = application.active_window() {
        window.present();
        return;
    }

    gtk::Window::set_default_icon_name(ICON_NAME);
    let window = ui::MainWindow::new(application);
    // One page: the snap has no captions, file transcription or snap
    // management of its own, and a tab that says so is noise.
    let view_stack = window.view_stack();
    view_stack.remove(&window.captions_nav());
    view_stack.remove(&window.transcribe_nav());
    view_stack.remove(&window.diagnostics_nav());

    let general_nav = window.general_nav();
    general_nav.replace(&[app::status_page(
        &gettextrs::gettext("Loading Myna Settings"),
        &gettextrs::gettext("Reading the installed settings schema…"),
        "content-loading-symbolic",
    )]);
    let overlay = window.overlay();
    app::install_appearance_policy_with(
        window.upcast_ref(),
        Rc::new(Platform::for_profile(Profile::Generic)),
    );
    window.present();

    // Closing the window stops the model card's poll; a download the
    // provider accepted goes on without it.
    let cancellation = CancellationToken::new();
    let cancelled = cancellation.clone();
    window.connect_destroy(move |_| cancelled.cancel());
    let card: Rc<RefCell<Option<Rc<ModelCard>>>> = Rc::new(RefCell::new(None));
    install_window_actions(&window, &overlay, &card);

    glib::idle_add_local_once(glib::clone!(
        #[weak]
        general_nav,
        #[weak]
        overlay,
        #[weak]
        window,
        #[strong]
        card,
        move || {
            let page = match GioClientSettings::open() {
                Ok(settings) => {
                    let writer = PersistenceWriter::spawn(GioClientSettings::open);
                    let controller =
                        MynaSettingsController::load(Rc::new(settings) as Rc<dyn ClientSettings>);
                    let model = ModelCard::install(
                        Rc::new(ProviderRpc::from_environment()) as Rc<dyn ModelProvider>,
                        &overlay,
                        &window,
                        cancellation,
                    );
                    *card.borrow_mut() = Some(model.clone());
                    settings_page(controller, writer, &overlay, &model)
                }
                Err(error) => app::error_page(&error.to_string()),
            };
            general_nav.replace(std::slice::from_ref(&page));
        }
    ));
}

/// The menu's two items: set-up starts the model download from the card,
/// and the issue form carries no diagnostics here (the deb's Diagnostics
/// page does).
fn install_window_actions(
    window: &ui::MainWindow,
    overlay: &adw::ToastOverlay,
    card: &Rc<RefCell<Option<Rc<ModelCard>>>>,
) {
    let setup = gio::SimpleAction::new("setup", None);
    let toast_overlay = overlay.clone();
    let setup_card = card.clone();
    setup.connect_activate(move |_, _| match setup_card.borrow().as_ref() {
        Some(card) => card.activate_primary(),
        None => toast_overlay.add_toast(adw::Toast::new(&gettextrs::gettext(
            "Install the speech model from the card at the top of this page.",
        ))),
    });
    window.add_action(&setup);

    let report_issue = gio::SimpleAction::new("report-issue", None);
    report_issue.connect_activate(|_, _| {
        let url = crate::diagnostics::issue_paste_url();
        if let Err(error) =
            gio::AppInfo::launch_default_for_uri(&url, None::<&gio::AppLaunchContext>)
        {
            glib::g_warning!(crate::LOG_DOMAIN, "could not open the issue form: {error}");
        }
    });
    window.add_action(&report_issue);
}

/// The Dictation page with the settings rows. There is no Model Settings
/// page here, so the row placed with the active model (the spoken language)
/// sits on this page too: the daemon reads it from the same store.
fn settings_page(
    controller: Rc<MynaSettingsController>,
    writer: PersistenceWriter,
    overlay: &adw::ToastOverlay,
    model: &Rc<ModelCard>,
) -> adw::NavigationPage {
    match controller.state() {
        PageState::Ready(rows) => {
            let page = ui::MynaPage::new();
            read_only_shortcut(&page);
            // The model card leads the page: while the model is absent it is
            // the only thing that matters.
            let preferences = page.preferences_page();
            preferences.remove(&page.settings_group());
            preferences.add(&model.group());
            preferences.add(&page.settings_group());
            let bindings = app::build_settings_rows(
                controller,
                writer,
                rows,
                &page.settings_group(),
                None,
                overlay,
            );
            page.connect_map(move |_| {
                let _ = &bindings;
            });
            page.upcast()
        }
        PageState::Loading => app::status_page(
            &gettextrs::gettext("Loading Myna Settings"),
            &gettextrs::gettext("Reading the installed settings schema…"),
            "content-loading-symbolic",
        ),
        PageState::Empty => app::status_page(
            &gettextrs::gettext("No Myna Settings"),
            &gettextrs::gettext("The installed schema does not declare any settings."),
            "edit-clear-all-symbolic",
        ),
        PageState::Error(message) => app::error_page(&message),
    }
}

/// The shortcut is the daemon's portal (#123): this build cannot read or
/// write the host's keyboard settings, so the row says where it is set and
/// offers no control.
fn read_only_shortcut(page: &ui::MynaPage) {
    page.shortcut_row()
        .set_subtitle(&crate::markup::escape_markup(&gettextrs::gettext(
            "Set in your desktop's keyboard settings.",
        )));
    page.shortcut_button().set_visible(false);
}

#[cfg(test)]
mod tests {
    /// The snap's D-Bus slot, the desktop entry's `StartupWMClass` and this
    /// app's id are one name; the icon stays the Settings icon the deb ships.
    #[test]
    fn the_confined_app_owns_the_settings_name_and_keeps_the_settings_icon() {
        assert_eq!(crate::APP_ID, "com.canonical.Myna.Settings");
        assert_eq!(crate::ICON_NAME, "com.canonical.Myna.Config");
    }
}
