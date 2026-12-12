//! Native configuration application for Myna.

/// The GLib log domain: `G_MESSAGES_DEBUG=myna-config` shows its debug lines.
pub const LOG_DOMAIN: &str = "myna-config";

pub mod active_backend;
pub mod adapters;
pub mod add_setup_ui;
mod add_step_ui;
pub mod addons;
pub mod app;
pub mod apply_plan;
pub mod backend_apply;
pub mod backend_controller;
pub mod backend_ui;
pub mod captions_live;
mod captions_look_ui;
pub mod command;
#[cfg(feature = "confined")]
pub mod confined;
mod daemon_owner;
pub mod diagnostics;
mod diarization_row;
pub mod domain;
pub mod engine_row;
mod file_grant;
pub mod graph_edit;
pub mod graph_editor_ui;
pub mod graphs_ui;
pub mod graphs_view;
pub mod hud_host;
pub mod install_failure;
pub mod install_progress;
mod kind_tabs;
pub mod list_editor_ui;
pub mod machine;
pub mod markup;
pub mod model_family;
pub mod myna_settings;
pub mod onboarding;
pub mod onboarding_ui;
pub mod operation_gate;
pub mod past_dictations_ui;
pub mod performance;
pub mod platform;
pub mod plugins;
mod plugins_ui;
pub mod ports;
pub mod presentation;
pub mod processing_ui;
mod secret_store;
pub mod setup_keys;
pub mod setup_start;
pub mod shortcut;
pub mod shortcut_ui;
pub mod snap_changes;
pub mod snap_install;
pub mod sound_preview;
pub mod sources;
mod step_list_view;
pub mod step_options;
mod step_options_ui;
pub mod step_view;
pub mod text_install;
pub mod text_models;
pub mod transcribe;
mod transcribe_ui;
pub mod ui;
pub mod version_skew;
mod voice_row;
pub mod voices;

/// The bus name the application owns. The deb's Settings and the snap's are
/// different applications: the confined one never manages snaps, and both may
/// run at once.
#[cfg(not(feature = "confined"))]
pub const APP_ID: &str = "com.canonical.Myna.Config";
#[cfg(feature = "confined")]
pub const APP_ID: &str = "com.canonical.Myna.Settings";

/// The icon both builds ship: the Settings icon in the deb's icon theme and
/// the confined app's gresource.
pub const ICON_NAME: &str = "com.canonical.Myna.Config";
pub const GETTEXT_DOMAIN: &str = "myna-config";
pub const USAGE: &str = "\
Usage: myna-config [OPTION | FILE...]

Native configuration application for Myna.

  --version      print the version and exit
  -h, --help     print this help and exit

Given audio or video files, Myna Settings transcribes them.";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    Launch,
    /// Launch and transcribe these files, as Open With sends them.
    Open(Vec<String>),
    PrintHelp,
    PrintVersion,
    /// Run a serialized apply plan as root. Not advertised in `USAGE`: the
    /// UI invokes it through `pkexec` and nothing else should.
    ApplyPlan(String),
    /// Run onboarding's serialized set-up plan as root, the same way.
    SetUp(String),
}

pub fn parse_args(args: impl IntoIterator<Item = String>) -> Result<Command, String> {
    let mut command = Command::Launch;
    let mut args = args.into_iter();

    while let Some(argument) = args.next() {
        let next = match argument.as_str() {
            file if !file.starts_with('-') => {
                match &mut command {
                    Command::Open(files) => files.push(file.to_owned()),
                    Command::Launch => command = Command::Open(vec![file.to_owned()]),
                    Command::PrintHelp
                    | Command::PrintVersion
                    | Command::ApplyPlan(_)
                    | Command::SetUp(_) => {
                        return Err(format!(
                            "myna-config: only one option may be specified\n\n{USAGE}"
                        ))
                    }
                }
                continue;
            }
            "--help" | "-h" => Command::PrintHelp,
            "--version" => Command::PrintVersion,
            flag @ (apply_plan::APPLY_PLAN_FLAG | apply_plan::SET_UP_FLAG) => {
                let Some(plan) = args.next() else {
                    return Err(format!("myna-config: {flag} requires a plan argument"));
                };
                if flag == apply_plan::SET_UP_FLAG {
                    Command::SetUp(plan)
                } else {
                    Command::ApplyPlan(plan)
                }
            }
            other => return Err(format!("myna-config: unknown option {other}\n\n{USAGE}")),
        };
        if command != Command::Launch {
            return Err(format!(
                "myna-config: only one option may be specified\n\n{USAGE}"
            ));
        }
        command = next;
    }

    Ok(command)
}

pub fn init_i18n() {
    // A tree build has no installed catalogs: the directory is the locale
    // directory itself, `<dir>/<lang>/LC_MESSAGES/myna-config.mo`
    // (`dev/dev-locales.sh` makes one). TextDomain looks under
    // `<dir>/locale` and, finding no catalog, never selects the domain.
    if let Some(directory) = std::env::var_os("MYNA_CONFIG_LOCALEDIR").filter(|d| !d.is_empty()) {
        gettextrs::setlocale(gettextrs::LocaleCategory::LcAll, "");
        drop(gettextrs::bindtextdomain(GETTEXT_DOMAIN, directory));
        drop(gettextrs::bind_textdomain_codeset(GETTEXT_DOMAIN, "UTF-8"));
        drop(gettextrs::textdomain(GETTEXT_DOMAIN));
        return;
    }
    drop(gettextrs::TextDomain::new(GETTEXT_DOMAIN).init());
}
