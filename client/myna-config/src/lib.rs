//! Native configuration application for Myna.

/// The `GLib` log domain: `G_MESSAGES_DEBUG=myna-config` shows its debug lines.
pub const LOG_DOMAIN: &str = "myna-config";

pub mod add_setup_ui;
mod add_step_ui;
pub mod app;
pub mod backend_ui;
#[cfg(test)]
mod bounce_audit;
mod captions_audio_ui;
pub mod captions_live;
mod captions_look_ui;
mod daemon_owner;
mod diarization_row;
pub mod graph_editor_ui;
pub mod graphs_ui;
pub mod gtk_complaints;
pub mod hud_host;
mod kind_tabs;
pub mod list_editor_ui;
pub mod onboarding_ui;
pub mod past_dictations_ui;
pub mod platform;
mod plugins_ui;
pub mod processing_ui;
pub mod shortcut_ui;
mod step_list_view;
mod step_options_ui;
mod switch_wait;
mod transcribe_ui;
pub mod ui;
mod voice_row;

pub const APP_ID: &str = "com.canonical.Myna.Config";
pub const GETTEXT_DOMAIN: &str = "myna-config";
pub const USAGE: &str = "\
Usage: myna-config [OPTION | FILE...]

Native configuration application for Myna.

  --runtime snap|native
                 how Myna is installed; by default the running daemon says
                 (MYNA_RUNTIME does the same)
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

/// Take `--runtime snap|native` (or `--runtime=...`) out of `args`.
pub fn take_runtime(
    args: &mut Vec<String>,
) -> Result<Option<myna_control::runtime::RuntimeKind>, String> {
    let Some(at) = args
        .iter()
        .position(|arg| arg == "--runtime" || arg.starts_with("--runtime="))
    else {
        return Ok(None);
    };
    let flag = args.remove(at);
    let name = match flag.strip_prefix("--runtime=") {
        Some(name) => name.to_owned(),
        None if at < args.len() => args.remove(at),
        None => {
            return Err(format!(
                "myna-config: --runtime requires snap or native\n\n{USAGE}"
            ));
        }
    };
    myna_control::adapters::parse_runtime(&name)
        .map(Some)
        .map_err(|why| format!("myna-config: {why}"))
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
                        ));
                    }
                }
                continue;
            }
            "--help" | "-h" => Command::PrintHelp,
            "--version" => Command::PrintVersion,
            flag @ (myna_control::adapters::snap::apply_plan::APPLY_PLAN_FLAG
            | myna_control::adapters::snap::apply_plan::SET_UP_FLAG) => {
                let Some(plan) = args.next() else {
                    return Err(format!("myna-config: {flag} requires a plan argument"));
                };
                if flag == myna_control::adapters::snap::apply_plan::SET_UP_FLAG {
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
