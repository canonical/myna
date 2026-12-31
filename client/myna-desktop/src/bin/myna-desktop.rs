#![expect(
    clippy::print_stdout,
    clippy::print_stderr,
    reason = "CLI entrypoint for --help, --status, --bind-shortcut, --stdin, and fatal startup errors"
)]

//! `myna-desktop` — the push-to-talk dictation app (plan T21/T22).
//!
//! Composes activation, the `IBus` text injector, and an activity indicator over a
//! live `myna-audio` `PipeWire` capture source and the `myna-orchestrator` session
//! into a [`DesktopController`].
//!
//! ## Activation
//!
//! Dictation must inject into *another* app, so activation must not depend on
//! terminal focus. The daemon registers its shortcut with the desktop's
//! `org.freedesktop.portal.GlobalShortcuts` portal and listens on a control
//! socket; either path pokes the same trigger. The portal's own dialog is the
//! rebinding UI. `--install-shortcut '<Super>t'` remains the manual fallback
//! for desktops without the portal.
//!
//! It is press-to-toggle: tap to start, tap again to stop. `--stdin` is
//! terminal debug (injects back into the terminal). The indicator is either
//! the myna-shell overlay (feature 004) or headless notifications.
//!
//! ```text
//!   myna-server --adapter whisper --socket /tmp/myna.sock &
//!   myna-desktop --socket /tmp/myna.sock --language en   # the daemon
//!   # focus a text field, tap the shortcut, speak, tap again → text is injected
//! ```
//!
//! ## Things that are resolved, not asked
//!
//! Two switches used to be the user's problem and are now the daemon's:
//! the indicator bus (`com.canonical.Myna.Dictation` is always served, falling back to
//! notifications by itself) and streaming preedit ([`resolve_preedit`]). Each still has an explicit override for
//! debugging, but a correct setup requires none of them.
//!
//! What *is* configurable is resolved in one place, [`Resolved`], with one
//! order: a command-line flag, then the user's settings value
//! (`com.canonical.Myna.Dictation`), then the built-in.

use std::path::PathBuf;
use std::process::{Command, ExitCode};
use std::sync::Arc;

use futures_util::future::FutureExt;

use myna_desktop::dbus::DictationService;
use myna_desktop::dbus::serve::{ServeError, ZbusBus};
use myna_desktop::indicator::dbus::DbusIndicator;
use myna_desktop::indicator::dynamic::DynamicIndicator;
use myna_desktop::indicator::notify::NotifyIndicator;
use myna_desktop::indicator::readiness::Readiness;
use myna_desktop::platform::Platform;
use myna_desktop::shortcut::control::{default_socket_path, send_toggle};
use myna_orchestrator::backend::share::{BackendSocket, Provider, ProviderDirs, ResolveError};

#[path = "myna_desktop/activation.rs"]
mod activation;
#[path = "myna_desktop/daemon.rs"]
mod daemon;
#[path = "myna_desktop/session.rs"]
mod session;
#[path = "myna_desktop/settings.rs"]
mod settings;

#[cfg(test)]
#[path = "myna_desktop/tests/mod.rs"]
mod tests;

use daemon::{ControllerExit, Handles, run_controller};
use settings::{Activation, Resolved, preedit_reason};

const USAGE: &str = "\
myna-desktop — push-to-talk dictation (T21/T22)

USAGE:
    myna-desktop --socket <path> [options]      # run the dictation daemon
    myna-desktop --toggle                       # start/stop the running daemon
    myna-desktop --install-shortcut <accel>     # fallback: bind a desktop shortcut to --toggle

Focus a text field, tap the shortcut to start, speak, tap again to stop. The
committed transcript is injected via IBus into that field.

The daemon always serves com.canonical.Myna.Dictation for the GNOME Shell extension,
and decides streaming preedit from your mode preference, else from whether the
backend streams. A correct setup needs none of the overrides below.

OPTIONS:
    --socket <path>    Unix socket of a running myna-server
    --provider-dir <d> directory to find providers under, re-checked at every
                       press (<d>/*/provider.env); repeatable, alias
                       --backend-dir. Default: $MYNA_PROVIDER_DIRS (colon
                       separated), else $XDG_RUNTIME_DIR/myna/providers and
                       /run/myna/providers. Not with --socket.
    --spawn-providers <d>
                       (repeatable) start the providers named in <d>/*.provider (EXEC=<shell
                       command>) and start them again when they exit; for a
                       packaging with no service manager (a Flatpak). They
                       publish into $XDG_RUNTIME_DIR/myna-spawned (in a Flatpak
                       $XDG_RUNTIME_DIR/app/$FLATPAK_ID/providers, which the
                       app's other programs search), which is then the only
                       provider directory searched, unless --provider-dir
                       names others. The files may also sit one level down.
    --watch-mounts     snapd content shares: notice a share connected after
                       start, and ask to be replaced when one is detached
    --language <lang>  language hint sent in the session config (e.g. en)
    --target <node>    PipeWire node.name to capture from (default: system default)
    --control-socket <path>
                       control-socket path (default: $XDG_RUNTIME_DIR/myna-desktop.sock)
    --status           print what this daemon has resolved, what the running one
                       is doing, and whether the backend is reachable, then exit
    --toggle           poke the running daemon over the control socket
    --install-shortcut FALLBACK: bind a desktop custom keybinding to --toggle
                       (e.g. '<Super>t'), then exit. The portal is preferred.

ACTIVATION (default: the GlobalShortcuts portal, with the control socket as
its fallback):
    --portal           register the shortcut with the desktop portal
    --control          the control socket only (poke it with --toggle)
    --stdin            DEBUG: drive from the terminal (injects into the terminal)

OVERRIDES (for debugging; the daemon resolves all three by itself):
    --preedit          force the in-flight hypothesis into the field's preedit
    --no-preedit       force commit-only, even in streaming mode
    --no-dbus          do not serve com.canonical.Myna.Dictation (notifications only).
                       Also opts out of the one-daemon-at-a-time guard, which
                       is that name: two daemons split the hotkey from the UI

    -h, --help         show this help
";

#[derive(Clone, Debug, Default)]
struct Args {
    /// Where to look for the backend. Deliberately *not* resolved here: the
    /// socket a content share supplies can appear, move and vanish under a
    /// `snap refresh` of the backend, so the daemon must not bake a path in at
    /// startup (see [`BackendSocket`]).
    backend: Option<BackendSocket>,
    language: Option<String>,
    target: Option<String>,
    control: Option<PathBuf>,
    toggle: bool,
    status: bool,
    install_shortcut: Option<String>,
    /// `None` = the default; `Some` = the user forced one.
    activation: Option<Activation>,
    /// `None` = resolve from the persisted streaming mode; `Some` = forced.
    preedit: Option<bool>,
    no_dbus: bool,
    /// Providers to run, and where they publish.
    spawn_providers: Option<(Vec<PathBuf>, PathBuf)>,
}

fn parse_args() -> Result<Args, String> {
    parse_args_in(std::env::args().skip(1).peekable(), |name| {
        std::env::var_os(name)
    })
}

#[cfg(test)]
fn parse_args_from(it: std::iter::Peekable<impl Iterator<Item = String>>) -> Result<Args, String> {
    parse_args_in(it, |name| std::env::var_os(name))
}

fn parse_args_in(
    mut it: std::iter::Peekable<impl Iterator<Item = String>>,
    env: impl Fn(&str) -> Option<std::ffi::OsString>,
) -> Result<Args, String> {
    let mut a = Args::default();
    let (mut socket, mut provider_dirs, mut watch_mounts) = (None, Vec::new(), false);
    let mut spawn_dirs: Vec<PathBuf> = Vec::new();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                print!("{USAGE}");
                std::process::exit(0);
            }
            "--socket" => socket = Some(PathBuf::from(next(&mut it, "--socket")?)),
            "--provider-dir" | "--backend-dir" => {
                provider_dirs.push(PathBuf::from(next(&mut it, &arg)?));
            }
            "--spawn-providers" => {
                spawn_dirs.push(PathBuf::from(next(&mut it, "--spawn-providers")?));
            }
            "--watch-mounts" => watch_mounts = true,
            "--language" => a.language = Some(next(&mut it, "--language")?),
            "--target" => a.target = Some(next(&mut it, "--target")?),
            "--control-socket" => {
                a.control = Some(PathBuf::from(next(&mut it, "--control-socket")?));
            }
            "--toggle" => a.toggle = true,
            "--status" => a.status = true,
            "--install-shortcut" => {
                a.install_shortcut = Some(next(&mut it, "--install-shortcut")?);
            }
            "--portal" => set_activation(&mut a, Activation::Portal)?,
            "--control" => set_activation(&mut a, Activation::Control)?,
            "--stdin" => set_activation(&mut a, Activation::Stdin)?,
            "--preedit" => a.preedit = Some(true),
            "--no-preedit" => a.preedit = Some(false),
            "--no-dbus" => a.no_dbus = true,
            other => return Err(format!("unknown argument: {other}\n\n{USAGE}")),
        }
    }
    if socket.is_some() && !provider_dirs.is_empty() {
        return Err("--socket and --provider-dir are alternatives (pick one)".into());
    }
    if !spawn_dirs.is_empty() {
        let published = spawn_published_dir(
            socket.is_some(),
            env("XDG_RUNTIME_DIR"),
            env("FLATPAK_ID")
                .and_then(|id| id.into_string().ok())
                .as_deref(),
        )?;
        if provider_dirs.is_empty() {
            provider_dirs.push(published.clone());
        }
        a.spawn_providers = Some((spawn_dirs, published));
    }
    a.backend = Some(match socket {
        Some(path) => BackendSocket::Fixed(path),
        None => BackendSocket::Search(
            ProviderDirs::discover(provider_dirs).watching_mounts(watch_mounts),
        ),
    });
    Ok(a)
}

/// Where the providers `--spawn-providers` starts publish, which is then the
/// directory searched.
fn spawn_published_dir(
    fixed_socket: bool,
    runtime: Option<std::ffi::OsString>,
    flatpak_id: Option<&str>,
) -> Result<PathBuf, String> {
    if fixed_socket {
        return Err("--spawn-providers and --socket are alternatives (pick one)".into());
    }
    let runtime = runtime
        .filter(|dir| !dir.is_empty())
        .ok_or("--spawn-providers needs $XDG_RUNTIME_DIR")?;
    Ok(myna_desktop::providers::published_dir(
        std::path::Path::new(&runtime),
        flatpak_id,
    ))
}

/// The activation flags are mutually exclusive: silently letting the last one
/// win would make `--control --stdin` look like it worked.
fn set_activation(a: &mut Args, mode: Activation) -> Result<(), String> {
    match a.activation {
        Some(existing) if existing != mode => Err(format!(
            "conflicting activation flags: {existing:?} and {mode:?} (pick one)"
        )),
        _ => {
            a.activation = Some(mode);
            Ok(())
        }
    }
}

/// Streaming preedit (R9) is a consequence of the transcription mode in
/// force, not a separate preference: hypotheses only exist in streaming mode,
/// so "show them in the field" follows the user's choice, else the backend's
/// own mode ([`myna_core::effective_mode`]). A batch-only backend never emits
/// `Unstable` anyway.
fn next(it: &mut impl Iterator<Item = String>, flag: &str) -> Result<String, String> {
    it.next().ok_or_else(|| format!("{flag} needs a value"))
}

fn control_path(args: &Args) -> PathBuf {
    args.control.clone().unwrap_or_else(default_socket_path)
}

/// What to say when `--toggle` cannot reach the daemon.
///
/// Resolved locally, like `--status`: this process is not the daemon, so the
/// two can disagree.
fn toggle_failure_hint(args: &Args) -> Vec<String> {
    toggle_hint_for(args.activation.unwrap_or_default())
}

fn toggle_hint_for(activation: Activation) -> Vec<String> {
    match activation {
        Activation::Stdin => vec![
            "activation is Stdin (debug): the daemon reads Enter from its own terminal and \
             opens no control socket."
                .into(),
        ],
        Activation::Portal | Activation::Control => {
            vec!["(is `myna-desktop --socket <path>` running?)".into()]
        }
    }
}

fn banner(args: &Args, resolved: &Resolved) {
    let sock = args
        .backend
        .as_ref()
        .map(BackendSocket::describe)
        .unwrap_or_default();
    match resolved.activation {
        Activation::Stdin => println!(
            "myna-desktop → {sock} — DEBUG stdin: Enter to start/stop (injects into THIS terminal)"
        ),
        Activation::Portal => {
            println!(
                "myna-desktop → {sock} — daemon ready; the desktop portal owns the dictation shortcut."
            );
            println!(
                "  set up the shortcut in Myna Settings to bind {}; dictation works without it via the control socket.",
                myna_desktop::shortcut::portal::PREFERRED_TRIGGER
            );
            println!(
                "  fallback: `myna-desktop --control --install-shortcut '<Super>t'`, or bind `{}`",
                toggle_command()
            );
        }
        Activation::Control => {
            println!(
                "myna-desktop → {sock} — daemon ready; tap your dictation shortcut to start/stop."
            );
            println!(
                "  if you haven't bound one yet: `myna-desktop --install-shortcut '<Super>t>'"
            );
            println!(
                "  or bind a keyboard shortcut (Myna Settings does it) to: `{}`",
                toggle_command()
            );
        }
    }
}

/// The command a desktop shortcut should invoke to poke the daemon: its
/// D-Bus `Toggle`, the same under every packaging.
fn toggle_command() -> String {
    myna_core::packaging::TOGGLE_COMMAND.to_owned()
}

/// `--install-shortcut <accel>`: FALLBACK for desktops without the
/// `GlobalShortcuts` portal. Binds a GNOME custom keybinding to the toggle,
/// appending to any existing custom keybindings (never clobbering).
///
/// Through dconf, which needs no schema: the snap cannot see the host's, and
/// gio there writes a keyfile. dconf reads `$XDG_CONFIG_HOME/dconf/user`
/// directly but writes through the session's dconf-service, which always
/// writes the real one; the snap points `XDG_CONFIG_HOME` there. An
/// unreadable database reads as no keybindings, and the merge would then
/// replace the user's list, so that refuses.
fn install_shortcut(accel: &str) -> ExitCode {
    const LIST: &str = "/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings";
    let entry = format!("{LIST}/myna/");
    let command = toggle_command();

    let config = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|dir| !dir.is_empty())
        .map_or_else(
            || PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config"),
            PathBuf::from,
        );
    let database = config.join("dconf/user");
    if let Err(e) = std::fs::File::open(&database) {
        eprintln!(
            "cannot read {}: {e} - not touching keybindings.",
            database.display()
        );
        eprintln!("bind one by hand: Settings > Keyboard > Custom Shortcuts > `{command}`");
        return ExitCode::FAILURE;
    }

    start_dconf_service();
    let current = Command::new("dconf")
        .args(["read", LIST])
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .unwrap_or_default();
    let ok = [
        (
            LIST.to_owned(),
            custom_keybindings_with(current.trim(), &entry),
        ),
        (format!("{entry}name"), gvariant_string("myna dictation")),
        (format!("{entry}command"), gvariant_string(&command)),
        (format!("{entry}binding"), gvariant_string(accel)),
    ]
    .iter()
    .all(|(key, value)| {
        Command::new("dconf")
            .args(["write", key, value])
            .status()
            .is_ok_and(|s| s.success())
    });

    if ok {
        println!("bound {accel} → `{command}`");
        println!("start the daemon, focus a field, tap {accel}.");
        ExitCode::SUCCESS
    } else {
        eprintln!("failed to set the GNOME keybinding through dconf.");
        eprintln!("bind one by hand: Settings > Keyboard > Custom Shortcuts > `{command}`");
        ExitCode::FAILURE
    }
}

/// Starts the session's dconf-service, which exits when idle. The snap's
/// profile lets `dconf write` talk only to a service that is already running:
/// the bus cannot name an unstarted one's label, so the first write is
/// denied. Asking the bus to start it is allowed.
fn start_dconf_service() {
    drop(zbus::block_on(async {
        let bus = zbus::Connection::session().await?;
        zbus::fdo::DBusProxy::new(&bus)
            .await?
            .start_service_by_name(
                zbus::names::WellKnownName::from_static_str_unchecked("ca.desrt.dconf"),
                0,
            )
            .await?;
        Ok::<(), zbus::Error>(())
    }));
}

/// The custom keybinding paths `current` lists (dconf's text, empty when
/// unset), with `entry` first if it is not there yet.
fn custom_keybindings_with(current: &str, entry: &str) -> String {
    let quoted = format!("'{entry}'");
    if current.contains(&quoted) {
        current.to_owned()
    } else if matches!(current, "" | "[]" | "@as []") {
        format!("[{quoted}]")
    } else {
        current.replacen('[', &format!("[{quoted}, "), 1)
    }
}

/// `text` as a `GVariant` string literal, as `dconf write` takes it.
fn gvariant_string(text: &str) -> String {
    format!("'{}'", text.replace('\\', "\\\\").replace('\'', "\\'"))
}

/// `--status`: one screen answering "what state is dictation in, and why".
///
/// Every line of this was previously somewhere else - the persisted values in
/// the settings store, what they resolved to and why in a journal line printed
/// once at startup, the live state on the bus, the backend socket nowhere at
/// all - so
/// answering the question meant knowing all four places and how they compose.
/// The composition is what this prints: not just the value in force, but where
/// it came from, because "I set that and nothing happened" is the question
/// being asked most of the time.
type ProbedBackend = Result<
    (
        Provider,
        Result<myna_core::Capabilities, myna_orchestrator::BackendError>,
    ),
    ResolveError,
>;

fn print_status(args: &Args) -> ExitCode {
    let rt = match cli_runtime() {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("cannot start async runtime: {e}");
            return ExitCode::FAILURE;
        }
    };
    // Asked before the settings table: the mode in force depends on it.
    let probed: Option<ProbedBackend> = args.backend.as_ref().map(|backend| {
        backend.resolve().map(|provider| {
            let caps = rt.block_on(myna_orchestrator::query_capabilities(&provider.socket));
            (provider, caps)
        })
    });
    let backend_streams = match &probed {
        Some(Ok((_, Ok(caps)))) => caps.streaming,
        _ => None,
    };

    let has_schema = myna_settings::settings::Store::open().is_some();
    let settings = myna_settings::Settings::load();
    let resolved = Resolved::new(args, &settings, backend_streams);

    print_settings_status(args, &settings, &resolved, has_schema);
    print_backend_status(args.backend.as_ref(), probed.as_ref());
    print_daemon_status(&rt);
    ExitCode::SUCCESS
}

fn print_settings_status(
    args: &Args,
    settings: &myna_settings::Settings,
    resolved: &Resolved,
    has_schema: bool,
) {
    println!(
        "settings   {} ({})",
        myna_settings::settings::SCHEMA_ID,
        if has_schema {
            "schema installed"
        } else {
            // The daemon reads defaults in this state, so say so here rather
            // than printing those defaults as if they were someone's choice.
            "schema NOT installed - every value below is the built-in default"
        }
    );
    let row = |key: &str, persisted: String, in_force: String, from: &str| {
        println!("  {key:<15} {persisted:<12} -> {in_force:<24} [{from}]");
    };
    row(
        "activation",
        "(flag only)".into(),
        format!("{:?}", resolved.activation),
        source(args.activation.is_some(), false),
    );
    row(
        "language",
        settings
            .language
            .clone()
            .unwrap_or_else(|| "(unset)".into()),
        resolved
            .language
            .clone()
            .unwrap_or_else(|| "(backend default)".into()),
        source(args.language.is_some(), settings.language.is_some()),
    );
    let mode = resolved.mode.effective();
    row(
        "streaming-mode",
        resolved.mode.choice.map_or("(unset)".into(), |choice| {
            format!("{choice:?}").to_lowercase()
        }),
        format!(
            "{}, preedit {}",
            format!("{:?}", mode.mode).to_lowercase(),
            resolved.preedit
        ),
        match (args.preedit, mode.source) {
            (Some(_), _) => "flag",
            (None, myna_core::ModeSource::User) => "settings",
            (None, myna_core::ModeSource::Backend) => "backend",
            (None, myna_core::ModeSource::Unknown) => "built-in",
        },
    );
}

fn print_backend_status(backend: Option<&BackendSocket>, probed: Option<&ProbedBackend>) {
    println!("\nbackend");
    match backend.zip(probed) {
        None => println!(
            "  {:<15} (none - pass --socket or --provider-dir)",
            "configured"
        ),
        Some((backend, probed)) => {
            println!("  {:<15} {}", "configured", backend.describe());
            match probed {
                Ok((provider, caps)) => {
                    if let Some(name) = &provider.id {
                        println!("  {:<15} {name}", "provider");
                    }
                    println!("  {:<15} {}", "resolves to", provider.socket.display());
                    match caps {
                        Ok(caps) => {
                            if caps.models.is_empty() {
                                println!("  {:<15} (backend did not report one)", "model");
                            } else {
                                println!("  {:<15} {}", "model", caps.models.join(", "));
                            }
                            println!(
                                "  {:<15} {}",
                                "streams",
                                caps.streaming
                                    .map_or("(backend did not say)".into(), |s| s.to_string())
                            );
                        }
                        Err(e) => println!("  {:<15} unknown ({e})", "model"),
                    }
                }
                Err(e) => {
                    println!("  {:<15} NOT reachable: {e}", "resolves to");
                    if let Some(hint) = backend.unreachable_hint() {
                        println!("  {:<15} ({hint})", "");
                    }
                }
            }
        }
    }
}

fn print_daemon_status(rt: &tokio::runtime::Runtime) {
    println!("\ndaemon     {}", myna_desktop::dbus::BUS_NAME);
    match rt.block_on(myna_desktop::dbus::status::read()) {
        Ok(status) => {
            println!("  {:<15} {}", "state", status.state);
            println!(
                "  {:<15} {}",
                "status",
                if status.status_message.is_empty() {
                    "(none)".into()
                } else {
                    status.status_message
                }
            );
        }
        // Not running is the common case for someone debugging, and it is an
        // answer, not a failure - so it reads as one and still exits 0.
        Err(e) => println!("  {:<15} not reachable ({e})", "state"),
    }
}

/// Which plane a resolved value came from - the same order as [`Resolved`].
fn source(flag: bool, user: bool) -> &'static str {
    if flag {
        "flag"
    } else if user {
        "settings"
    } else {
        "built-in"
    }
}

/// Initialize both gettext domains this package owns.
///
/// `MYNA_DESKTOP_LOCALEDIR` (when set) is the only override; every other
/// catalog is found by gettext itself through the default data dirs
/// (`XDG_DATA_DIRS`, else `/usr/local/share` and `/usr/share`) — which is
/// where the snap stages its `.mo` files, so no path logic belongs here.
///
/// Order matters: the orchestrator domain inits first and the desktop's last,
/// so `textdomain()` ends on the desktop domain — what the plain `gettext()`
/// calls in this crate expect. Each `init()` also sets the process locale
/// from the environment.
fn init_i18n() {
    let mut orchestrator = gettextrs::TextDomain::new(myna_orchestrator::i18n::GETTEXT_DOMAIN);
    let mut desktop = gettextrs::TextDomain::new("myna-desktop");
    if let Ok(dir) = std::env::var("MYNA_DESKTOP_LOCALEDIR")
        && !dir.is_empty()
    {
        orchestrator = orchestrator.push(dir.clone());
        desktop = desktop.push(dir);
    }
    drop(orchestrator.init());
    drop(desktop.init());
}

fn main() -> ExitCode {
    init_i18n();

    let args = match parse_args() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };

    // Non-daemon subcommands first (no IBus / server needed).
    if let Some(accel) = &args.install_shortcut {
        if let Some(refusal) = Platform::current().install_shortcut_refusal(&toggle_command()) {
            eprintln!("{refusal}");
            return ExitCode::FAILURE;
        }
        return install_shortcut(accel);
    }
    if args.status {
        return print_status(&args);
    }
    if args.toggle {
        let path = control_path(&args);
        let rt = match cli_runtime() {
            Ok(rt) => rt,
            Err(e) => {
                eprintln!("cannot start runtime: {e}");
                return ExitCode::FAILURE;
            }
        };
        return match rt.block_on(send_toggle(&path)) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!(
                    "cannot reach the myna-desktop daemon at {}: {e}",
                    path.display()
                );
                for line in toggle_failure_hint(&args) {
                    eprintln!("  {line}");
                }
                ExitCode::FAILURE
            }
        };
    }

    let Some(backend_socket) = args.backend.clone() else {
        eprintln!("no backend configured\n\n{USAGE}");
        return ExitCode::FAILURE;
    };

    // Everything resolvable, resolved once: flags, then the user's settings,
    // then the built-in.
    let settings = myna_settings::Settings::load();
    let resolved = Resolved::new(&args, &settings, None);
    myna_core::info_log!(
        "settings",
        "activation {:?}, language {}, preedit {} ({})",
        resolved.activation,
        resolved.language.as_deref().unwrap_or("(backend default)"),
        resolved.preedit,
        preedit_reason(args.preedit, resolved.mode.effective())
    );

    run_headless(backend_socket, args, resolved)
}

/// A runtime for a subcommand: one round trip, then exit.
fn cli_runtime() -> std::io::Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
}

/// The daemon's runtime, sized here rather than by tokio.
///
/// Left unset, tokio takes `available_parallelism()`, which on Linux probes
/// the cgroup v2 CPU quota by walking `cpu.max` up the hierarchy - and snapd's
/// base template only covers cgroup v1, so confined that is four `AppArmor`
/// denials per process before falling back to the affinity mask it wanted
/// anyway. Naming the number removes the probe, and two is the right number on
/// its own terms: everything here waits on something else (the
/// backend socket, `IBus`, `PipeWire`), and blocking work has its own pool.
fn daemon_runtime() -> std::io::Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
}

/// How long the daemon's exit waits for blocking work before leaving it.
const RUNTIME_GRACE: std::time::Duration = std::time::Duration::from_secs(1);

/// Stop the runtime without waiting on blocking work: dropping it waits for
/// every `spawn_blocking` task for as long as it runs, so one stuck sleep
/// kept a daemon that had already decided to exit alive and deaf to SIGTERM.
fn stop_runtime(rt: tokio::runtime::Runtime) {
    rt.shutdown_timeout(RUNTIME_GRACE);
}

fn report_exit(exit: ControllerExit) -> ExitCode {
    match exit {
        ControllerExit::TriggerClosed => {
            println!("bye");
            ExitCode::SUCCESS
        }
        ControllerExit::Terminated => {
            eprintln!("termination signal received; exiting");
            ExitCode::SUCCESS
        }
        ControllerExit::Retired => {
            eprintln!(
                "a model (https://bugs.launchpad.net/snapd/+bug/2175592) or the file portal was unmounted from this daemon; exiting so the service restarts and mounts what is there"
            );
            ExitCode::FAILURE
        }
        ControllerExit::BusLost => {
            eprintln!(
                "session bus connection lost (logout?); exiting so the service restarts on the new bus"
            );
            ExitCode::FAILURE
        }
        ControllerExit::ModelConnected => {
            eprintln!(
                "a model was connected after this daemon started; exiting so the service restarts and can see it"
            );
            ExitCode::FAILURE
        }
    }
}

/// Default path: desktop-notification feedback (no focus-perturbing window).
fn run_headless(backend_socket: BackendSocket, args: Args, resolved: Resolved) -> ExitCode {
    let rt = match daemon_runtime() {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("cannot start async runtime: {e}");
            return ExitCode::FAILURE;
        }
    };
    let handles = Handles::new(&resolved);
    if let Some((dirs, published)) = args.spawn_providers.clone() {
        rt.spawn(myna_desktop::providers::supervise(
            dirs,
            published,
            resolved.named_models(),
        ));
    }
    if myna_desktop::adapters::current().kind == myna_core::packaging::Kind::Flatpak {
        rt.spawn(myna_desktop::autostart::request_once(
            myna_desktop::autostart::commandline(std::env::args()),
            handles.autostart.clone(),
        ));
    }
    let exit = if args.no_dbus {
        rt.block_on(run_controller(
            backend_socket,
            args,
            resolved,
            NotifyIndicator::new(),
            Readiness::new(),
            None,
            None,
            handles,
        ))
    } else {
        rt.block_on(run_headless_dbus(backend_socket, args, resolved, handles))
    };
    stop_runtime(rt);
    report_exit(exit)
}

/// The default indicator path: serve `com.canonical.Myna.Dictation` and publish through
/// it (feature 004 — the HUD consumes it). Falls back to desktop
/// notifications when the session bus is unreachable or the name can't be
/// owned, and dynamically suppresses the notification fallback while any HUD
/// client is registered via `RegisterClient` (the `myna-hud`
/// `com.canonical.Myna.Hud` singletons). `--no-dbus` forces the notification
/// path.
async fn run_headless_dbus(
    backend_socket: BackendSocket,
    args: Args,
    resolved: Resolved,
    mut handles: Handles,
) -> ControllerExit {
    let served = ZbusBus::serve_with(
        Some(handles.trigger.poke()),
        handles.sounds.previewer(),
        Some(Arc::clone(&handles.rescan)),
        Some(Arc::clone(&handles.clipboard)),
        Some(Arc::clone(&handles.files)),
        Some(Arc::clone(&handles.activity)),
        Some(handles.captions.clone()),
        Some(handles.binding.clone()),
    );
    match served.await {
        Ok(bus) => {
            let clients = bus.client_registry();
            let bus_lost = bus.lost().boxed();
            let readiness = Readiness::new();
            let engine_scans = bus.engine_scans();
            let service = DictationService::new(bus);
            tokio::spawn(daemon::publish_engines(
                service.bus(),
                backend_socket.clone(),
                engine_scans,
            ));
            let dbus_indicator = DbusIndicator::new(service.bus(), readiness.clone())
                .activity(Arc::clone(&handles.activity));
            if let Some(out) = handles.activity_out.take() {
                myna_desktop::activity::publish(Arc::clone(&handles.activity), out, service.bus());
            }
            let notify = NotifyIndicator::new();
            let indicator = DynamicIndicator::new(dbus_indicator, notify, clients);
            let pump_bus = service.bus();
            eprintln!("serving com.canonical.Myna.Dictation on the session bus");
            run_controller(
                backend_socket,
                args,
                resolved,
                indicator,
                readiness,
                Some(pump_bus),
                Some(bus_lost),
                handles,
            )
            .await
        }
        Err(ServeError::AlreadyRunning { owner_pid }) => {
            let who = owner_pid
                .map(|pid| format!(" (pid {pid})"))
                .unwrap_or_default();
            eprintln!(
                "cannot acquire com.canonical.Myna.Dictation — another myna-desktop already owns it{who}"
            );
            eprintln!("  falling back to desktop notifications for this instance");
            eprintln!(
                "  (the first owner keeps the hotkey; this instance will not receive presses while it lives — stop it first, or use --no-dbus for an intentional second instance)"
            );
            run_controller(
                backend_socket,
                args,
                resolved,
                NotifyIndicator::new(),
                Readiness::new(),
                None,
                None,
                handles,
            )
            .await
        }
        Err(ServeError::Bus(e)) => {
            eprintln!("cannot serve com.canonical.Myna.Dictation ({e}); falling back");
            eprintln!(
                "  (a 'GUID mismatch' means DBUS_SESSION_BUS_ADDRESS is stale - e.g. a tmux/screen"
            );
            eprintln!(
                "   server surviving logout; fix with: export DBUS_SESSION_BUS_ADDRESS=unix:path=$XDG_RUNTIME_DIR/bus)"
            );
            run_controller(
                backend_socket,
                args,
                resolved,
                NotifyIndicator::new(),
                Readiness::new(),
                None,
                None,
                handles,
            )
            .await
        }
    }
}
