//! `myna-desktop` — the push-to-talk dictation app (plan T21/T22).
//!
//! Composes activation, the IBus text injector, and an activity indicator over a
//! live `myna-audio` PipeWire capture source and the `myna-orchestrator` session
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
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::{BoxFuture, FutureExt};

use myna_audio::{CaptureSource, PipeWireBackend};
use myna_core::SoundSet;
use myna_core::{AudioFormat, SessionConfig};
use myna_desktop::controller::{ChannelSink, SessionRun};
use myna_desktop::dbus::serve::{ServeError, ZbusBus};
use myna_desktop::dbus::{DictationService, PropertyValue, SharedBus};
use myna_desktop::hold::BusDraftView;
use myna_desktop::indicator::dbus::DbusIndicator;
use myna_desktop::indicator::dynamic::DynamicIndicator;
use myna_desktop::indicator::notify::NotifyIndicator;
use myna_desktop::indicator::readiness::{Readiness, ReadinessTee};
use myna_desktop::inject::lazy::{IbusConnect, LazyInjector};
use myna_desktop::inject::Injector as _;
use myna_desktop::platform::Platform;
use myna_desktop::process::{pipeline::Pipeline, providers};
use myna_desktop::shortcut::control::{default_socket_path, listen, send_toggle, ControlTrigger};
use myna_desktop::shortcut::portal::Binding;
use myna_desktop::sound::{
    player::{Player, Previewer},
    quiet::Quiet,
    Chiming,
};
use myna_desktop::{AutoStop, DesktopController, Indicator, Live, RunEnd, Session};
use myna_orchestrator::backend::lost;
use myna_orchestrator::backend::share::{BackendSocket, ResolveError};
use myna_orchestrator::{
    run_dictation, BackendError, OrchestratorEvent, StdinTrigger, StopHandle, WsUnixIe115Backend,
};
use tokio::sync::mpsc;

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
    --backend-dir <d>  directory to find the backend socket under, re-checked at
                       every press (<d>/*/provider.env - how the snap wires the
                       `backend` content share). One of these two is required.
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

/// How a press reaches the daemon.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Activation {
    /// The desktop portal owns the shortcut; the control socket stays bound
    /// as the fallback and for `--toggle`.
    #[default]
    Portal,
    /// Control socket only, poked by a desktop custom shortcut bound to
    /// `--toggle` (the `--install-shortcut` fallback).
    Control,
    /// DEBUG: Enter on stdin; injects back into the launching terminal.
    Stdin,
}

/// Everything the daemon works out for itself, resolved once at startup.
///
/// A command-line flag wins, then the user's settings value, then the
/// built-in - the backend's own mode for preedit. Activation is an argv-only
/// override: the portal is the default, `--control` selects the fallback
/// path, and `--stdin` is debug-only.
#[derive(Debug, PartialEq)]
struct Resolved {
    activation: Activation,
    language: Option<String>,
    /// The user's local dictionary (GitHub issue #1), raw as read from
    /// settings - no argv override exists for this one. Normalized only at
    /// the point a `SessionConfig` is built.
    vocabulary: Vec<String>,
    preedit: bool,
    mode: ModeInputs,
    auto_stop: AutoStop,
    sounds: bool,
    history: Option<u64>,
    sound_set: SoundSet,
    /// The processing graph in use, if any.
    graph: Option<myna_core::graphs::Graph>,
    /// Every saved graph: a press may run one other than the one in use.
    processing: myna_core::graphs::Graphs,
    /// The captions graphs switched on.
    captions: Vec<myna_core::graphs::Graph>,
    /// The model a graph naming none of its own runs on.
    speech_model: Option<String>,
}

impl Resolved {
    /// `backend_streams` is the backend's `Capabilities.streaming`, `None`
    /// until a press has asked it.
    fn new(args: &Args, settings: &myna_core::Settings, backend_streams: Option<bool>) -> Self {
        let activation = args.activation.unwrap_or_default();
        let mode = ModeInputs {
            choice: settings.streaming_mode,
            backend_streams,
        };
        Self {
            activation,
            language: args.language.clone().or_else(|| settings.language.clone()),
            vocabulary: settings.vocabulary.clone(),
            preedit: resolve_preedit(args.preedit, mode.effective().mode),
            mode,
            auto_stop: resolve_auto_stop(activation, settings.silence_timeout),
            sounds: settings.sounds,
            history: settings.processing_history.then_some(settings.history_keep),
            sound_set: settings.sound_set,
            graph: settings.processing.active().cloned(),
            processing: settings.processing.clone(),
            captions: myna_desktop::captions::enabled_graphs(
                &settings.processing,
                &settings.enabled_captions,
            ),
            speech_model: settings.speech_model.clone(),
        }
    }
}

/// What the transcription mode resolves from. They arrive separately - the
/// choice from the settings watch, the backend's mode from each press's
/// capabilities query - so [`LiveSettings`] keeps both under one lock.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct ModeInputs {
    choice: Option<myna_core::StreamingMode>,
    backend_streams: Option<bool>,
}

impl ModeInputs {
    fn effective(&self) -> myna_core::EffectiveMode {
        myna_core::effective_mode(self.choice, self.backend_streams)
    }
}

/// The session-ending policy for this activation. Only a toggle has no
/// release edge to end on: the control socket, whose every poke flips. The
/// debug stdin trigger keeps the key as the whole authority.
fn resolve_auto_stop(activation: Activation, silence_secs: u32) -> AutoStop {
    match activation {
        Activation::Portal | Activation::Control => {
            AutoStop::toggle(Duration::from_secs(u64::from(silence_secs)))
        }
        Activation::Stdin => AutoStop::off(),
    }
}

/// The part of [`Resolved`] the daemon keeps re-reading while it runs.
///
/// Resolving once at startup made a restart the price of every settings
/// change, for every writer there is (`myna.config`, a Settings page, another
/// snap - T54). The precedence does not move: a change re-runs
/// [`Resolved::new`] with the same flags, so a `--language`
/// on the command line still outranks a settings write made an hour later, and
/// only the answer lands in these cells.
///
/// The two settings-backed knobs, and the two whose readers ask for them
/// again anyway - preedit at each transcript event, language at each press.
///
/// `hud_style` is a third kind: not resolved against anything and never read
/// by this daemon, only *carried* to the HUD over the bus. It lives here
/// because this is where the one settings subscription is, and one
/// subscription is the point - see [`myna_desktop::dbus::hud_style`] for the
/// bug that a second, independently-backed settings reader caused.
#[derive(Clone)]
struct LiveSettings {
    preedit: Live<bool>,
    mode: Arc<std::sync::Mutex<ModeInputs>>,
    language: Live<Option<String>>,
    /// Raw as settings hand it over; read per press like `language`, and
    /// normalized there (not here) before it reaches a `SessionConfig`.
    vocabulary: Live<Vec<String>>,
    /// Read at every stats tick of a running session, so a changed timeout
    /// applies to the session in progress.
    auto_stop: Live<AutoStop>,
    sounds: Live<bool>,
    /// Seconds the record keeps a dictation, none while it is off; read as
    /// each ends.
    history: Live<Option<u64>>,
    /// Shared with the [`Player`], which reads it at every cue.
    sound_set: Live<SoundSet>,
    /// Open while the start cue can be heard, so the model never is.
    quiet: Quiet,
    hud_style: Arc<tokio::sync::watch::Sender<String>>,
    /// Read at each press, and published as `ActiveChain`.
    graph: Arc<tokio::sync::watch::Sender<Option<myna_core::graphs::Graph>>>,
    /// Every saved graph, for a press a setup's own keys started.
    processing: Arc<std::sync::Mutex<myna_core::graphs::Graphs>>,
    /// The setup the latest poke named.
    requested: myna_desktop::shortcut::control::Requested,
    /// The file being transcribed, which names its own setup.
    files: Arc<myna_desktop::files::FileJobs>,
    /// The captions graphs switched on, as the caption runner follows them.
    captions: Arc<tokio::sync::watch::Sender<Vec<myna_core::graphs::Graph>>>,
    /// Myna's model: what a graph naming none runs on, read per session.
    speech_model: Live<Option<String>>,
    /// The caption overlay's switch and look, published to the shell that draws it.
    captions_announce: Arc<tokio::sync::watch::Sender<bool>>,
    captions_look: Arc<tokio::sync::watch::Sender<myna_core::captions_look::Look>>,
}

impl LiveSettings {
    fn new(resolved: &Resolved, sound_set: Live<SoundSet>) -> Self {
        Self {
            preedit: Live::new(resolved.preedit),
            mode: Arc::new(std::sync::Mutex::new(resolved.mode)),
            language: Live::new(resolved.language.clone()),
            vocabulary: Live::new(resolved.vocabulary.clone()),
            auto_stop: Live::new(resolved.auto_stop),
            sounds: Live::new(resolved.sounds),
            history: Live::new(resolved.history),
            sound_set,
            quiet: Quiet::default(),
            // The schema default until the first read in `follow`; a machine
            // with no schema installed keeps it, which is the same answer
            // `Settings::load` gives there.
            hud_style: Arc::new(tokio::sync::watch::Sender::new(
                myna_core::settings::DEFAULT_HUD_STYLE.to_string(),
            )),
            graph: Arc::new(tokio::sync::watch::Sender::new(resolved.graph.clone())),
            processing: Arc::new(std::sync::Mutex::new(resolved.processing.clone())),
            requested: Default::default(),
            files: Default::default(),
            captions: Arc::new(tokio::sync::watch::Sender::new(resolved.captions.clone())),
            speech_model: Live::new(resolved.speech_model.clone()),
            captions_announce: Arc::new(tokio::sync::watch::Sender::new(false)),
            captions_look: Arc::new(tokio::sync::watch::Sender::new(Default::default())),
        }
    }

    fn with_quiet(mut self, quiet: Quiet) -> Self {
        self.quiet = quiet;
        self
    }

    fn with_files(mut self, files: Arc<myna_desktop::files::FileJobs>) -> Self {
        self.files = files;
        self
    }

    fn with_requested(mut self, requested: myna_desktop::shortcut::control::Requested) -> Self {
        self.requested = requested;
        self
    }

    /// The graph this press runs: the setup whose own keys started it, else
    /// the one in use. Read as the session starts.
    fn press_graph(&self) -> Option<myna_core::graphs::Graph> {
        let requested = self.requested.get();
        let processing = self.processing.lock().unwrap_or_else(|p| p.into_inner());
        processing.for_press(requested.as_deref()).cloned()
    }

    /// The model snap `graph` runs on: its own, else Myna's, else none (the
    /// only one connected). Read per session, so a change applies at the next.
    fn model_for(&self, graph: Option<&myna_core::graphs::Graph>) -> Option<String> {
        myna_core::graphs::model_snap(
            graph.and_then(|g| g.model.snap.clone()),
            self.speech_model.get(),
        )
    }

    /// The graph the file job under way runs: the setup it names, whatever
    /// its kind.
    fn file_graph(&self) -> Option<myna_core::graphs::Graph> {
        let setup = self.files.setup()?;
        let processing = self.processing.lock().unwrap_or_else(|p| p.into_inner());
        processing.graph(&setup).cloned()
    }

    /// Subscribe to the settings store, writing every change through these
    /// cells. The returned watch must outlive the controller - dropping it
    /// ends the subscription.
    fn follow(&self, args: &Args, bus: Option<SharedBus>) -> Option<myna_core::SettingsWatch> {
        let watch = myna_core::settings::watch({
            let (args, live) = (args.clone(), self.clone());
            move |settings| live.settings_changed(&args, &settings)
        });
        if watch.is_some() {
            // The value this daemon started from was read before the
            // subscription existed. Re-read once now that it does, so a change
            // made in that window is applied instead of waiting for the next
            // one - a daemon started at login races anything the session
            // autostarts alongside it.
            self.settings_changed(args, &myna_core::Settings::load());
        } else {
            // Not a failure: the same missing schema that makes `Settings::load`
            // read defaults. Said out loud because "my change did nothing" is
            // otherwise indistinguishable from a bug in the watch.
            myna_core::info_log!(
                "settings",
                "no {} schema installed - settings are startup-only",
                myna_core::settings::SCHEMA_ID
            );
        }
        // Started after the initial read above, so the HUD is told the real
        // style once rather than the default and then a correction.
        if let Some(bus) = bus {
            tokio::spawn(myna_desktop::dbus::hud_style::run(
                bus.clone(),
                self.hud_style.subscribe(),
            ));
            tokio::spawn(myna_desktop::dbus::captions_view::run(
                bus,
                self.captions_announce.subscribe(),
                self.captions_look.subscribe(),
            ));
        }
        watch
    }

    fn settings_changed(&self, args: &Args, settings: &myna_core::Settings) {
        let mut mode = self.mode.lock().unwrap_or_else(|p| p.into_inner());
        let now = Resolved::new(args, settings, mode.backend_streams);
        *mode = now.mode;
        self.apply(&now, &preedit_reason(args.preedit, now.mode.effective()));
        self.carry_hud_style(settings);
        self.captions_announce.send_if_modified(|on| {
            std::mem::replace(on, settings.captions_announce) != settings.captions_announce
        });
        self.captions_look.send_if_modified(|look| {
            let changed = *look != settings.captions_look;
            look.clone_from(&settings.captions_look);
            changed
        });
    }

    /// What a press's capabilities query said about the backend now serving.
    /// Asked per press because a backend swap or an engine setting can change
    /// the answer behind the same socket.
    fn backend_learned(&self, forced: Option<bool>, backend_streams: Option<bool>) {
        let mut mode = self.mode.lock().unwrap_or_else(|p| p.into_inner());
        if mode.backend_streams == backend_streams {
            return;
        }
        myna_core::info_log!(
            "settings",
            "backend streams -> {}",
            backend_streams.map_or("unknown".into(), |s| s.to_string())
        );
        mode.backend_streams = backend_streams;
        let effective = mode.effective();
        self.apply_preedit(
            resolve_preedit(forced, effective.mode),
            &preedit_reason(forced, effective),
        );
    }

    /// Hand the `hud-style` nick to the forwarder. Unresolved and unvalidated
    /// on purpose: the schema constrains it on the way in and the renderer
    /// falls back on anything it does not know, so a daemon that "corrected" a
    /// newer nick would be the thing stopping a newer HUD from honouring it.
    fn carry_hud_style(&self, settings: &myna_core::Settings) {
        let nick = settings
            .hud_style
            .clone()
            .unwrap_or_else(|| myna_core::settings::DEFAULT_HUD_STYLE.to_string());
        if *self.hud_style.borrow() == nick {
            return;
        }
        myna_core::info_log!("settings", "hud-style -> {nick} (live, pushed to the HUD)");
        self.hud_style.send_replace(nick);
    }

    /// Write the new resolution through, logging only what actually moved -
    /// GSettings notifies per key, so most changes touch neither of these.
    ///
    /// A change that resolves to the value already in force is the interesting
    /// *silent* case (a flag outranks it), so it is logged too - at the debug
    /// tier, where it explains "I changed it and nothing happened" without
    /// filling a long-lived daemon's journal.
    fn apply(&self, resolved: &Resolved, reason: &str) {
        self.apply_preedit(resolved.preedit, reason);
        if self.language.get() != resolved.language {
            myna_core::info_log!(
                "settings",
                "language -> {} (live, from the next press)",
                resolved.language.as_deref().unwrap_or("(backend default)")
            );
            self.language.set(resolved.language.clone());
        }
        if self.vocabulary.get() != resolved.vocabulary {
            myna_core::info_log!(
                "settings",
                "vocabulary -> {} word(s) (live, from the next press)",
                resolved.vocabulary.len()
            );
            self.vocabulary.set(resolved.vocabulary.clone());
        }
        if self.auto_stop.get() != resolved.auto_stop {
            myna_core::info_log!(
                "settings",
                "silence timeout -> {:?} (live, applies to a running session)",
                resolved.auto_stop.silence
            );
            self.auto_stop.set(resolved.auto_stop);
        }
        if self.speech_model.get() != resolved.speech_model {
            myna_core::info_log!(
                "settings",
                "speech model -> {} (live, from the next session)",
                resolved
                    .speech_model
                    .as_deref()
                    .unwrap_or("(the only one connected)")
            );
            self.speech_model.set(resolved.speech_model.clone());
        }
        *self.processing.lock().unwrap_or_else(|p| p.into_inner()) = resolved.processing.clone();
        self.captions.send_if_modified(|on| {
            let changed = *on != resolved.captions;
            if changed {
                myna_core::info_log!(
                    "settings",
                    "captions graphs on: {}",
                    resolved.captions.len()
                );
                on.clone_from(&resolved.captions);
            }
            changed
        });
        if *self.graph.borrow() != resolved.graph {
            myna_core::info_log!(
                "settings",
                "graph -> {} (live, from the next press)",
                resolved.graph.as_ref().map_or("none", |c| c.name.as_str())
            );
            self.graph.send_replace(resolved.graph.clone());
        }
        if self.sounds.get() != resolved.sounds {
            myna_core::info_log!("settings", "sounds -> {} (live)", resolved.sounds);
            self.sounds.set(resolved.sounds);
        }
        if self.history.get() != resolved.history {
            myna_core::info_log!("settings", "processing history -> {:?}", resolved.history);
            self.history.set(resolved.history);
        }
        if self.sound_set.get() != resolved.sound_set {
            myna_core::info_log!(
                "settings",
                "sound set -> {} (live)",
                resolved.sound_set.nick()
            );
            self.sound_set.set(resolved.sound_set);
        }
    }

    fn apply_preedit(&self, preedit: bool, reason: &str) {
        if self.preedit.get() != preedit {
            myna_core::info_log!("settings", "preedit -> {preedit} ({reason})");
            self.preedit.set(preedit);
        } else {
            myna_core::dbg_log!("settings", "preedit stays {preedit} ({reason})");
        }
    }
}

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
}

fn parse_args() -> Result<Args, String> {
    parse_args_from(std::env::args().skip(1).peekable())
}

fn parse_args_from(
    mut it: std::iter::Peekable<impl Iterator<Item = String>>,
) -> Result<Args, String> {
    let mut a = Args::default();
    let (mut socket, mut backend_dir) = (None, None);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                print!("{USAGE}");
                std::process::exit(0);
            }
            "--socket" => socket = Some(PathBuf::from(next(&mut it, "--socket")?)),
            "--backend-dir" => backend_dir = Some(PathBuf::from(next(&mut it, "--backend-dir")?)),
            "--language" => a.language = Some(next(&mut it, "--language")?),
            "--target" => a.target = Some(next(&mut it, "--target")?),
            "--control-socket" => {
                a.control = Some(PathBuf::from(next(&mut it, "--control-socket")?))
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
    a.backend = BackendSocket::from_flags(socket, backend_dir)?;
    Ok(a)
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
///
/// The injector still has the final say downstream: the controller renders a
/// preedit only where the backend has a real preedit region
/// (`Injector::capabilities`).
fn resolve_preedit(forced: Option<bool>, mode: myna_core::StreamingMode) -> bool {
    forced.unwrap_or(mode == myna_core::StreamingMode::Streaming)
}

/// Why preedit came out the way it did, for the journal.
///
/// It is the one setting nobody typed, so "why are partials not showing" has
/// to be answerable from the log alone: a flag forced it, the user's choice
/// decided it, or the backend's own mode did. Kept separate from
/// [`resolve_preedit`] so that resolving - which now happens again on every
/// settings change - stays silent, and only the startup line and an actual
/// change say anything.
fn preedit_reason(forced: Option<bool>, mode: myna_core::EffectiveMode) -> String {
    match forced {
        Some(forced) => format!("forced {forced} by flag"),
        None => format!("from {mode}"),
    }
}

/// The backend's `Capabilities.streaming`, `None` when it does not say or
/// cannot be asked.
async fn backend_streams(socket: &std::path::Path) -> Option<bool> {
    match myna_orchestrator::query_capabilities(socket).await {
        Ok(caps) => caps.streaming,
        Err(e) => {
            myna_core::dbg_log!("settings", "capabilities query failed: {e}");
            None
        }
    }
}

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

/// The microphone a press records from: the `--target` override, else the
/// one the setup picked. None is the system default.
fn press_microphone(
    over: Option<&str>,
    graph: Option<&myna_core::graphs::Graph>,
) -> Option<String> {
    use myna_core::graphs::Source;
    over.map(str::to_owned).or_else(|| {
        if let Source::Mic { node } = &graph?.source {
            Some(node.clone())
        } else {
            None
        }
    })
}

/// What a press leaves for the record of past dictations: the microphone's
/// audio and the speech model that heard it.
#[derive(Clone)]
struct PressRecord {
    tape: myna_desktop::tape::Tape,
    served: Live<Option<(String, String)>>,
}

/// Build the per-Press session factory: a fresh backend connection + live
/// capture source, run through the orchestrator (capture-at-press, ready-gated).
///
/// NOTE (T21 follow-up): negotiate `input_format` from server capabilities
/// (capabilities.query) rather than assuming the default; the shipped adapters
/// accept the default 16 kHz s16le mono, so the MVP uses it directly.
fn make_session(
    args: &Args,
    live: &LiveSettings,
    readiness: Readiness,
    pump_bus: Option<SharedBus>,
    restart: Arc<tokio::sync::Notify>,
    files: Option<Arc<myna_desktop::files::FileJobs>>,
    record: Option<PressRecord>,
) -> impl FnMut(mpsc::Sender<OrchestratorEvent>) -> Session + Send + 'static {
    #[expect(
        clippy::expect_used,
        reason = "main validates args.backend.is_some() before starting the daemon"
    )]
    let backend_socket = args.backend.clone().expect("daemon requires a backend");
    let language = live.language.clone();
    let vocabulary = live.vocabulary.clone();
    let target = args.target.clone();
    let forced_preedit = args.preedit;
    let live = live.clone();
    let quiet = live.quiet.clone();
    move |events: mpsc::Sender<OrchestratorEvent>| {
        let readiness = readiness.clone();
        // Reset readiness synchronously, right here — when the session is
        // created (i.e. when the controller calls `session.start()`), not
        // lazily inside the `async move` block below. The controller
        // publishes `IndicatorState::Recording` immediately after
        // `session.start()` returns, before this future is ever polled; if
        // `ready_seen` were still `true` from the *previous* utterance at
        // that moment, `map_state` would publish `"recording"` first, only
        // flipping to `"loading"` once this future is finally polled and the
        // old `r.reset()` ran — a spurious recording→loading→recording
        // triple-flip on the wire that the GNOME Shell HUD renders as a
        // flicker on (re)start (no debounce there, by design elsewhere).
        // Resetting here instead means `ready_seen` is already `false` before
        // the controller ever reads it, so only one clean loading→recording
        // transition is published. Before resolving the backend, too: a
        // press with no model to reach is a session that never got Ready.
        readiness.reset();
        // Re-resolved per Press, so a backend connected (or refreshed, or
        // swapped) after the daemon started is picked up without a restart,
        // and a switch to a graph on another model applies at once.
        let graph = if files.is_some() {
            live.file_graph()
        } else {
            live.press_graph()
        };
        let wanted = live.model_for(graph.as_ref());
        let served = record.as_ref().map(|r| &r.served);
        if let Some(served) = served {
            served.set(None);
        }
        let socket = match backend_socket.resolve_for(wanted.as_deref()) {
            Ok(provider) => {
                if let (Some(served), Some(snap)) = (served, provider.snap_name) {
                    let engine = graph.as_ref().and_then(|g| g.model.engine.clone());
                    served.set(Some((snap, engine.unwrap_or_default())));
                }
                provider.socket
            }
            Err(e) => {
                if e.needs_restart() {
                    restart.notify_one();
                }
                return no_backend(e);
            }
        };
        let backend = WsUnixIe115Backend::new(&socket);
        // A file is a pipe of PCM: no microphone, no level meter, ended by
        // its own end. When speaker labels are enabled on this setup, tee the
        // PCM for offline diarization and ask the speech backend for word times.
        let want_speakers = files.is_some() && graph.as_ref().is_some_and(|g| g.speaker_labels);
        let pipe = files.as_ref().and_then(|files| {
            let fd = files.take_pcm()?;
            let tee = want_speakers.then(|| {
                let buf = Arc::new(std::sync::Mutex::new(Vec::new()));
                files.set_pcm_tee(buf.clone());
                buf
            });
            Some(myna_desktop::files::PcmPipe::with_tee(fd, tee))
        });
        let capture = match pipe {
            Some(Ok(pipe)) => Err(pipe),
            Some(Err(e)) => return failed_file(e),
            None => {
                let mut builder = CaptureSource::builder(AudioFormat::default());
                if let Some(node) = press_microphone(target.as_deref(), graph.as_ref()) {
                    builder = builder.target(node);
                }
                Ok(builder.backend(Box::new(PipeWireBackend::new())).build())
            }
        };
        let (stop, stats) = match &capture {
            Ok(source) => (source.stop_handle(), Some(source.stats())),
            Err(_) => (StopHandle::default(), None),
        };
        // The microphone is taped only while the record is kept: what it
        // heard goes into the record with the dictation, nowhere else.
        let tape = record.as_ref().map(|r| r.tape.clone()).filter(|tape| {
            tape.clear();
            live.history.get().is_some()
        });
        let config = SessionConfig {
            // Read here rather than captured above, for the same reason the
            // backend socket is: a value changed after login applies at the
            // next press, without a restart.
            language: language.get(),
            keywords: vocabulary.get(),
            timestamp_granularity: want_speakers.then(|| "word".to_owned()),
            engine: graph.as_ref().and_then(|g| g.model.engine.clone()),
            ..Default::default()
        };
        // --dbus: pump the capture level meter onto com.canonical.Myna.Dictation for the
        // session's lifetime (the pump ends when the source drops its stats
        // sender at session end). Grab the receiver before the source moves.
        let pump = pump_bus
            .clone()
            .zip(capture.as_ref().ok())
            .map(|(bus, source)| (bus, source.stats()));
        // Beside the session rather than ahead of it: preedit is read per
        // transcript event, and the answer lands long before the first one.
        let learn = {
            let (live, socket) = (live.clone(), socket.clone());
            async move { live.backend_learned(forced_preedit, backend_streams(&socket).await) }
        };
        let quiet = quiet.clone();
        let run: SessionRun = Box::pin(async move {
            tokio::spawn(learn);
            if let Some((bus, stats)) = pump {
                tokio::spawn(myna_desktop::dbus::pump::run(bus, stats));
            }
            // Tee the event stream so the indicators can tell loading from
            // listening (R4).
            let mut sink = ReadinessTee::new(ChannelSink(events), readiness);
            match (capture, tape) {
                (Ok(source), Some(tape)) => {
                    run_dictation(&backend, config, tape.record(quiet.mute(source)), &mut sink)
                        .await
                }
                (Ok(source), None) => {
                    run_dictation(&backend, config, quiet.mute(source), &mut sink).await
                }
                (Err(pipe), _) => run_dictation(&backend, config, pipe, &mut sink).await,
            }
        });
        Session { run, stop, stats }
    }
}

/// The captions graphs' own sessions: a capture of the node a source
/// resolved to, through the same backend socket dictation uses. A backend
/// connected after the daemon started is not picked up here: only a press
/// restarts the daemon, and a restart would end the captions.
struct CaptionBackend {
    socket: BackendSocket,
    language: Live<Option<String>>,
    speech_model: Live<Option<String>>,
    /// Where the text providers are, for the steps of a setup.
    text_dir: Option<PathBuf>,
    /// The voice a captions setup's Read aloud output speaks with: the one
    /// dictation uses, so what is said never overlaps.
    speaker: Arc<myna_desktop::speech::VoiceSpeech>,
}

impl myna_desktop::captions::CaptionSessions for CaptionBackend {
    fn speaker(&self) -> Option<Arc<dyn myna_platform::speech::Speaker>> {
        Some(self.speaker.clone())
    }

    fn processor(
        &self,
        graph: &myna_core::graphs::Graph,
    ) -> Box<dyn myna_desktop::process::pipeline::Processor> {
        let language = Some(graph.language.clone())
            .filter(|l| !l.is_empty())
            .or_else(|| self.language.get());
        let dir = self.text_dir.clone();
        let own = graph.clone();
        let mut pipeline = Pipeline::new(
            tokio::sync::watch::channel(None).1,
            Live::new(language),
            Live::new(None),
            move || dir.as_deref().map(providers::sources).unwrap_or_default(),
        )
        .per_press(move || Some(own.clone()));
        myna_desktop::process::pipeline::Processor::prepare(&mut pipeline);
        Box::new(pipeline)
    }

    fn start(
        &self,
        graph: &myna_core::graphs::Graph,
        target: myna_audio::Target,
        events: mpsc::Sender<OrchestratorEvent>,
    ) -> Session {
        let wanted =
            myna_core::graphs::model_snap(graph.model.snap.clone(), self.speech_model.get());
        let socket = match self.socket.resolve_for(wanted.as_deref()) {
            Ok(provider) => provider.socket,
            Err(e) => return no_backend(e),
        };
        let backend = WsUnixIe115Backend::new(&socket);
        let source = CaptureSource::builder(AudioFormat::default())
            .capture_target(target)
            .role(myna_audio::CaptureRole::Captions)
            .backend(Box::new(PipeWireBackend::new()))
            .build();
        let stop = source.stop_handle();
        // Whether audio flows, which ends a wait on a quiet source.
        let stats = Some(source.stats());
        let language = Some(graph.language.clone())
            .filter(|l| !l.is_empty())
            .or_else(|| self.language.get());
        let config = SessionConfig {
            language,
            timestamp_granularity: graph.speaker_labels.then(|| "word".to_owned()),
            engine: graph.model.engine.clone(),
            ..Default::default()
        };
        let run: SessionRun = Box::pin(async move {
            let mut sink = ChannelSink(events);
            run_dictation(&backend, config, source, &mut sink).await
        });
        Session { run, stop, stats }
    }

    fn start_diarized(
        &self,
        graph: &myna_core::graphs::Graph,
        target: myna_audio::Target,
        events: mpsc::Sender<OrchestratorEvent>,
        turns_tx: mpsc::Sender<Vec<myna_core::diarization::SpeakerTurn>>,
    ) -> Session {
        let diar_sock = graph
            .speaker_labels
            .then(|| myna_desktop::diarization::discover_socket(self.text_dir.as_deref()))
            .flatten();
        let Some(diar_sock) = diar_sock else {
            return self.start(graph, target, events);
        };
        let wanted =
            myna_core::graphs::model_snap(graph.model.snap.clone(), self.speech_model.get());
        let socket = match self.socket.resolve_for(wanted.as_deref()) {
            Ok(provider) => provider.socket,
            Err(e) => return no_backend(e),
        };
        let backend = WsUnixIe115Backend::new(&socket);
        let source = CaptureSource::builder(AudioFormat::default())
            .capture_target(target)
            .role(myna_audio::CaptureRole::Captions)
            .backend(Box::new(PipeWireBackend::new()))
            .build();
        let stop = source.stop_handle();
        let stats = Some(source.stats());
        let language = Some(graph.language.clone())
            .filter(|l| !l.is_empty())
            .or_else(|| self.language.get());
        let config = SessionConfig {
            language,
            timestamp_granularity: Some("word".to_owned()),
            engine: graph.model.engine.clone(),
            ..Default::default()
        };
        let run: SessionRun = Box::pin(async move {
            let mut sink = ChannelSink(events);
            match myna_desktop::diarization::open_live(&diar_sock).await {
                Ok(live) => {
                    let mut rx = live.turns_rx;
                    let pump = tokio::spawn(async move {
                        while let Some(turns) = rx.recv().await {
                            if turns_tx.send(turns).await.is_err() {
                                break;
                            }
                        }
                    });
                    let teed =
                        myna_desktop::diarization::TeeAudioSource::new(source, live.audio_tx);
                    let res = run_dictation(&backend, config, teed, &mut sink).await;
                    pump.abort();
                    res
                }
                Err(e) => {
                    myna_core::info_log!("captions", "live diarization unavailable: {e}");
                    run_dictation(&backend, config, source, &mut sink).await
                }
            }
        });
        Session { run, stop, stats }
    }
}

/// Follow the captions graphs that are switched on. Without PipeWire there
/// is nothing to listen to: said once, and dictation goes on.
fn spawn_captions(
    args: &Args,
    live: &LiveSettings,
    board: myna_desktop::captions::Board,
    speaker: Arc<myna_desktop::speech::VoiceSpeech>,
) {
    let Some(socket) = args.backend.clone() else {
        return;
    };
    let nodes = match myna_audio::AudioNodes::new() {
        Ok(nodes) => nodes,
        Err(e) => {
            myna_core::info_log!("captions", "off: cannot list audio nodes ({e})");
            return;
        }
    };
    let text_dir = match &socket {
        BackendSocket::Search(dir) => Some(dir.clone()),
        _ => None,
    };
    let sessions = Arc::new(CaptionBackend {
        socket,
        language: live.language.clone(),
        speech_model: live.speech_model.clone(),
        text_dir,
        speaker,
    });
    let wanted = live.captions.subscribe();
    tokio::spawn(async move {
        // Kept for as long as the runner runs: dropping it ends the watch.
        let _nodes_alive = &nodes;
        myna_desktop::captions::serve(
            wanted,
            nodes.watch(),
            sessions,
            board,
            myna_desktop::captions::Timing::default(),
        )
        .await;
    });
}

/// A file whose pipe could not be read: the session fails at once.
fn failed_file(e: std::io::Error) -> Session {
    let run: SessionRun = Box::pin(async move { Err(BackendError::Transport(e.to_string())) });
    (run, StopHandle::default()).into()
}

/// The session a Press gets when no backend is connected: it fails
/// immediately, which the controller reports on the indicator exactly like any
/// other backend error. Not exiting matters - "no backend yet" is the normal
/// state between `snap install myna` and the first `snap connect`, and it is a
/// state the user fixes without touching the daemon.
fn no_backend(e: ResolveError) -> Session {
    let run: SessionRun = Box::pin(async move { Err(BackendError::Resolve(e)) });
    (run, StopHandle::default()).into()
}

/// The daemon's sound player and the set it plays from. Made before the bus
/// is served, because `PreviewSounds` plays through the same player.
struct Sounds {
    /// `None` when the player thread could not start: dictation goes on
    /// silently.
    player: Option<Player>,
    set: Live<SoundSet>,
}

impl Sounds {
    fn spawn(resolved: &Resolved) -> Self {
        let set = Live::new(resolved.sound_set);
        let player = Player::spawn(set.clone())
            .inspect_err(|e| eprintln!("myna-desktop: no sound player ({e}); cues are off"))
            .ok();
        Self { player, set }
    }

    fn previewer(&self) -> Option<Previewer> {
        self.player.as_ref().map(Player::previewer)
    }
}

/// What the daemon makes before it serves the bus, because the bus's methods
/// act through it: `Toggle` pokes the trigger and `PreviewSounds` plays on the
/// player.
struct Handles {
    trigger: ControlTrigger,
    /// The portal path's shortcut binding, requested explicitly by Myna
    /// Settings through `RequestShortcut`; Toggle never asks for a bind.
    binding: Binding,
    /// Whether setup (model ready + shortcut bound) lets dictation start.
    setup_ready: Arc<AtomicBool>,
    sounds: Sounds,
    /// What `ScanTextModels` notifies.
    rescan: Arc<tokio::sync::Notify>,
    /// What `TakeClipboard` and `ClipboardOwned` answer for, and the
    /// pipeline's Clipboard output asks through.
    clipboard: Arc<myna_desktop::dbus::clipboard::Broker>,
    /// What `TranscribeFile` queues and the pipeline and session run.
    files: Arc<myna_desktop::files::FileJobs>,
    /// What the live captions say, published as `Captions`.
    captions: myna_desktop::captions::Board,
    /// The long phases, shown and said; `activity_out` is what it
    /// publishes, taken once the bus is up.
    activity: Arc<myna_desktop::activity::Tracker>,
    activity_out: Option<mpsc::UnboundedReceiver<myna_desktop::activity::Out>>,
}

impl Handles {
    fn new(resolved: &Resolved) -> Self {
        let (activity, activity_out) =
            myna_desktop::activity::Tracker::new(myna_core::activity::Timing::default());
        let trigger = ControlTrigger::new();
        let binding = Binding::new();
        let setup_ready = Arc::new(AtomicBool::new(resolved.activation != Activation::Portal));
        if resolved.activation == Activation::Portal {
            let ready = setup_ready.clone();
            trigger.poke().gate(move || ready.load(Ordering::SeqCst));
            trigger.poke().on_blocked(|| {
                myna_core::info_log!(
                    "trigger",
                    "dictation blocked: finish Myna setup (speech model and keyboard shortcut) in Myna Settings"
                );
            });
        }
        Self {
            activity: Arc::new(activity),
            activity_out: Some(activity_out),
            trigger,
            binding,
            setup_ready,
            sounds: Sounds::spawn(resolved),
            rescan: Default::default(),
            clipboard: Default::default(),
            files: Default::default(),
            captions: Default::default(),
        }
    }
}

/// The indicator, heard as well as seen while the `sounds` setting is on.
fn with_sounds(
    indicator: impl Indicator + 'static,
    player: Option<Player>,
    live: &LiveSettings,
) -> Box<dyn Indicator> {
    match player {
        Some(chime) => Box::new(Chiming::new(indicator, chime, live.sounds.clone())),
        None => Box::new(indicator),
    }
}

/// Publish how the key reaches the daemon. Old Myna Settings releases read
/// this to decide whether they must install a desktop shortcut themselves.
async fn publish_activation(bus: &Option<SharedBus>, value: &str) {
    if let Some(bus) = bus {
        bus.lock()
            .await
            .set_property("Activation", PropertyValue::Str(value.to_owned()))
            .await;
    }
}

/// The portal task and the handle that stops it (and closes a pending dialog).
struct PortalTask {
    binding: Binding,
    handle: tokio::task::JoinHandle<()>,
}

impl PortalTask {
    async fn stop(self) {
        self.binding.shutdown();
        match tokio::time::timeout(PORTAL_STOP_TIMEOUT, self.handle).await {
            Ok(Ok(())) => {}
            Ok(Err(error)) => myna_core::dbg_log!("trigger", "portal task ended badly: {error}"),
            Err(_) => {
                myna_core::dbg_log!("trigger", "portal task did not close its request in time")
            }
        }
    }
}

/// Poll the model and portal state into the `Setup` property and the Toggle
/// gate. Dictation is refused until both the model is ready and the shortcut
/// is bound; the explicit setup action in Settings opens the dialog.
fn spawn_setup_monitor(
    backend: Option<BackendSocket>,
    bus: Option<SharedBus>,
    binding: Binding,
    ready: Arc<AtomicBool>,
) {
    tokio::spawn(async move {
        let mut last = String::new();
        loop {
            let model_ready = match &backend {
                Some(backend) => myna_desktop::setup::model_ready(backend).await,
                None => false,
            };
            let status = binding.status();
            let complete =
                model_ready && status == myna_desktop::shortcut::portal::ShortcutStatus::Bound;
            ready.store(complete, Ordering::SeqCst);
            let json = myna_desktop::setup::report_json(model_ready, status);
            if json != last {
                last = json.clone();
                if let Some(bus) = &bus {
                    bus.lock()
                        .await
                        .set_property("Setup", PropertyValue::Str(json))
                        .await;
                }
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    });
}

/// The portal path's two sources: the control socket stays bound as the
/// fallback, and the portal task binds the shortcut when Myna Settings asks
/// through `RequestShortcut`. Startup is quiet unless a confirmed shortcut
/// can be restored; dictation never opens the shortcut dialog.
async fn portal_activation(
    args: &Args,
    pump_bus: &Option<SharedBus>,
    trigger: &ControlTrigger,
    binding: Binding,
) -> PortalTask {
    publish_activation(pump_bus, "control").await;
    tokio::spawn(listen(control_path(args), trigger.poke()));
    let handle = tokio::spawn(myna_desktop::shortcut::portal::serve(
        trigger.poke(),
        pump_bus.clone(),
        binding.clone(),
    ));
    PortalTask { binding, handle }
}

/// The fallback path: only the control socket, poked by a desktop shortcut.
async fn control_activation(args: &Args, pump_bus: &Option<SharedBus>, trigger: &ControlTrigger) {
    publish_activation(pump_bus, "control").await;
    tokio::spawn(listen(control_path(args), trigger.poke()));
}

/// Build and run the controller with the given indicator (tokio side).
///
/// Nothing here is allowed to end the process. Every boundary this composes -
/// IBus, the control socket, the backend - is a thing that comes and goes
/// independently of the daemon: IBus restarts on an input-source change, the
/// backend socket is re-created by
/// `snap refresh`, and at PAM login none of them exist yet. Treating any of
/// them as a startup precondition turned "start before the compositor" into
/// five restarts in five seconds and then a permanently failed unit, which is
/// the *normal* boot for a user daemon, not a corner case.
///
/// So: connect the injector lazily ([`LazyInjector`], at the Press that needs
/// it), retry the control socket forever ([`listen`]), resolve the backend
/// per Press ([`no_backend`]) - and let each of them report itself on the
/// indicator instead.
async fn run_controller(
    args: Args,
    resolved: Resolved,
    indicator: impl Indicator + 'static,
    readiness: Readiness,
    pump_bus: Option<SharedBus>,
    bus_lost: Option<BoxFuture<'static, ()>>,
    handles: Handles,
) -> ExitCode {
    let Handles {
        trigger,
        binding,
        setup_ready,
        sounds,
        rescan,
        clipboard,
        files,
        activity,
        captions,
        ..
    } = handles;
    let live = LiveSettings::new(&resolved, sounds.set)
        .with_quiet(
            sounds
                .player
                .as_ref()
                .map(Player::quiet)
                .unwrap_or_default(),
        )
        .with_requested(trigger.poke().requested())
        .with_files(files.clone());
    // Held for the controller's whole life, and no longer: the subscription
    // exists to serve this controller, and dropping the handle stops it.
    let _settings_watch = live.follow(&args, pump_bus.clone());
    let restart = Arc::new(tokio::sync::Notify::new());

    // Text models are found where the speech backend is: on the same plug.
    let backend_dir = match &args.backend {
        Some(BackendSocket::Search(dir)) => Some(dir.clone()),
        _ => None,
    };
    files.set_backend_dir(backend_dir.clone());
    // One for both pipelines, so a file's reading waits for a dictation's.
    let speaker = Arc::new(myna_desktop::speech::VoiceSpeech::new(backend_dir.clone()));
    let backend_watched = backend_dir.clone();
    let pipeline = Pipeline::new(
        live.graph.subscribe(),
        live.language.clone(),
        live.history.clone(),
        move || {
            backend_dir
                .as_deref()
                .map(providers::sources)
                .unwrap_or_default()
        },
    );
    let tape = myna_desktop::tape::Tape::default();
    let served = Live::new(None);
    let pipeline = pipeline
        .clipboard(clipboard.clone())
        .activity(activity.clone())
        .tape(tape.clone())
        .served(served.clone())
        .speaker(speaker.clone());
    let pipeline = pipeline.per_press({
        let live = live.clone();
        move || live.press_graph()
    });
    pipeline.rescan_on(rescan);
    // A file is its own job beside the dictation: its steps and outputs, its
    // own backend session, no indicator, cues or press.
    let file_pipeline = Pipeline::new(
        live.graph.subscribe(),
        live.language.clone(),
        live.history.clone(),
        {
            let dir = backend_watched.clone();
            move || dir.as_deref().map(providers::sources).unwrap_or_default()
        },
    )
    .clipboard(clipboard)
    .speaker(speaker.clone())
    .files(files.clone())
    .activity(activity.clone())
    .per_press({
        let live = live.clone();
        move || live.file_graph()
    });
    tokio::spawn(myna_desktop::files::serve(
        files.clone(),
        make_session(
            &args,
            &live,
            Readiness::new(),
            None,
            restart.clone(),
            Some(files.clone()),
            None,
        ),
        file_pipeline,
        Some(activity.clone()),
    ));
    // Live captions: off until a captions graph is switched on, and only
    // where the bus can show them.
    if pump_bus.is_some() {
        spawn_captions(&args, &live, captions, speaker.clone());
    }
    if let Some(bus) = &pump_bus {
        tokio::spawn(publish_processing(
            bus.clone(),
            live.graph.subscribe(),
            pipeline.catalog(),
        ));
    }
    if let (Some(bus), Some(backend)) = (&pump_bus, args.backend.clone()) {
        tokio::spawn(publish_engines(bus.clone(), backend));
    }
    let injector = LazyInjector::new(IbusConnect);
    // Every poke reaches the text input backend at once, a held key's repeats
    // too: they keep its grab's blip open while the controller is busy.
    trigger.hear(injector.activation());
    let builder = DesktopController::builder()
        .injector(injector)
        .indicator(with_sounds(indicator, sounds.player, &live))
        .session(make_session(
            &args,
            &live,
            readiness,
            pump_bus.clone(),
            restart.clone(),
            None,
            Some(PressRecord { tape, served }),
        ))
        .preedit(live.preedit.clone())
        .auto_stop(live.auto_stop.clone())
        .processor(pipeline);
    let builder = match &pump_bus {
        Some(bus) => builder.draft(BusDraftView::new(bus.clone())),
        None => builder,
    };

    // The shares sit under the backend directory; losing one is
    // snapd#2175592 (see `lost`), which only a fresh process gets over.
    let builder = match &backend_watched {
        Some(dir) => builder.retire_when(lost::watch(dir)),
        None => builder,
    };

    let mut portal = None;
    let mut controller = match resolved.activation {
        // Debug only, and the one trigger whose end is a real user intent:
        // Ctrl-D means "stop", so it is not retried.
        Activation::Stdin => builder.trigger(StdinTrigger::new()).build(),
        Activation::Portal => {
            spawn_setup_monitor(
                args.backend.clone(),
                pump_bus.clone(),
                binding.clone(),
                setup_ready,
            );
            // Read by Myna Settings releases that also knew the portal; the
            // portal task flips this to `portal` once its session exists.
            portal = Some(portal_activation(&args, &pump_bus, &trigger, binding).await);
            builder.trigger(trigger).build()
        }
        Activation::Control => {
            control_activation(&args, &pump_bus, &trigger).await;
            builder.trigger(trigger).build()
        }
    };

    banner(&args, &resolved);
    // A served bus that dies takes the daemon with it (`ZbusBus::lost`):
    // non-zero, so `Restart=on-failure` starts a fresh one on the new bus.
    let bus_lost = bus_lost.unwrap_or_else(|| futures_util::future::pending().boxed());
    finish_controller(
        controller.run(),
        &restart,
        bus_lost,
        shutdown_signal(),
        &mut portal,
    )
    .await
}

/// Wait for the controller to end or for one of the daemon's exit conditions,
/// then stop the portal task on every path so a pending dialog is closed
/// before the process exits.
async fn finish_controller(
    run: impl std::future::Future<Output = RunEnd>,
    restart: &Arc<tokio::sync::Notify>,
    bus_lost: BoxFuture<'static, ()>,
    shutdown: impl std::future::Future<Output = ()>,
    portal: &mut Option<PortalTask>,
) -> ExitCode {
    let end = tokio::select! {
        end = run => match end {
            RunEnd::TriggerClosed => {
                println!("bye");
                ExitCode::SUCCESS
            }
            // Non-zero, so `Restart=on-failure` starts a fresh one.
            RunEnd::Retired => {
                eprintln!(
                    "a model was unmounted from this daemon (https://bugs.launchpad.net/snapd/+bug/2175592); exiting so the service restarts and mounts what is connected"
                );
                ExitCode::FAILURE
            }
        },
        () = bus_lost => {
            eprintln!(
                "session bus connection lost (logout?); exiting so the service restarts on the new bus"
            );
            ExitCode::FAILURE
        }
        // A model connected after this process started is mounted only in
        // the namespace a fresh process joins (`Unusable::unmounted`). The
        // press that found it shows its notice for a moment first.
        () = async {
            restart.notified().await;
            tokio::time::sleep(RESTART_GRACE).await;
        } => {
            eprintln!(
                "a model was connected after this daemon started; exiting so the service restarts and can see it"
            );
            ExitCode::FAILURE
        }
        () = shutdown => {
            eprintln!("termination signal received; exiting");
            ExitCode::SUCCESS
        }
    };
    if let Some(portal) = portal.take() {
        portal.stop().await;
    }
    end
}

/// Resolve on SIGTERM (systemd stop/restart) or SIGINT (a foreground daemon).
async fn shutdown_signal() {
    use tokio::signal::unix::{signal, SignalKind};
    let mut terminate = match signal(SignalKind::terminate()) {
        Ok(signal) => signal,
        Err(error) => {
            myna_core::dbg_log!("desktop", "cannot watch SIGTERM: {error}");
            futures_util::future::pending::<()>().await;
            return;
        }
    };
    let mut interrupt = match signal(SignalKind::interrupt()) {
        Ok(signal) => signal,
        Err(error) => {
            myna_core::dbg_log!("desktop", "cannot watch SIGINT: {error}");
            futures_util::future::pending::<()>().await;
            return;
        }
    };
    tokio::select! {
        _ = terminate.recv() => {}
        _ = interrupt.recv() => {}
    }
}

/// `value` as the JSON a property holds; empty, and logged, if it will not
/// serialise.
fn property_json<T: serde::Serialize>(name: &str, value: &T) -> String {
    match serde_json::to_string(value) {
        Ok(json) => json,
        Err(err) => {
            myna_core::dbg_log!("dbus", "failed to serialize {name}: {err}");
            String::new()
        }
    }
}

/// Publish `ActiveChain`, `TextModels` and `Voices` as each changes.
async fn publish_processing(
    bus: SharedBus,
    mut graph: tokio::sync::watch::Receiver<Option<myna_core::graphs::Graph>>,
    mut catalog: tokio::sync::watch::Receiver<providers::Catalog>,
) {
    loop {
        let id = graph.borrow_and_update().as_ref().map(|c| c.id.clone());
        let (models, voices) = {
            let catalog = catalog.borrow_and_update();
            (
                property_json("TextModels", &catalog.served),
                property_json("Voices", &catalog.voices),
            )
        };
        {
            let mut bus = bus.lock().await;
            bus.set_property("Voices", PropertyValue::Str(voices)).await;
            bus.set_property("ActiveChain", PropertyValue::Str(id.unwrap_or_default()))
                .await;
            bus.set_property("TextModels", PropertyValue::Str(models))
                .await;
        }
        let changed = tokio::select! {
            changed = graph.changed() => changed,
            changed = catalog.changed() => changed,
        };
        if changed.is_err() {
            return;
        }
    }
}

/// How often `ModelEngines` is read again: what is free and what is loaded
/// move with the machine, and Settings shows them before a person chooses.
const ENGINES_EVERY: Duration = Duration::from_secs(15);

/// Publish `ModelEngines` and `Features` as the connected models report
/// them, each only when it changes.
async fn publish_engines(bus: SharedBus, backend: BackendSocket) {
    let mut last = (String::new(), String::new());
    loop {
        let found = myna_desktop::engines::scan(&backend).await;
        let engines = if found.engines.is_empty() {
            String::new()
        } else {
            to_json("ModelEngines", &found.engines)
        };
        let features = to_json("Features", &found.features);
        for (name, json, was) in [
            ("ModelEngines", engines, &mut last.0),
            ("Features", features, &mut last.1),
        ] {
            if json != *was {
                bus.lock()
                    .await
                    .set_property(name, PropertyValue::Str(json.clone()))
                    .await;
                *was = json;
            }
        }
        tokio::time::sleep(ENGINES_EVERY).await;
    }
}

/// `value` as a property's JSON; empty when it cannot be written.
fn to_json(property: &str, value: &impl serde::Serialize) -> String {
    serde_json::to_string(value).unwrap_or_else(|err| {
        myna_core::dbg_log!("dbus", "failed to serialize {property}: {err}");
        String::new()
    })
}

/// How long the notice of a press that needs a restart shows before it.
const RESTART_GRACE: Duration = Duration::from_secs(3);

/// How long shutdown waits for the portal task to close a pending request
/// and its session. Each Close is bounded by portal.rs's 2 s CLOSE_TIMEOUT, so
/// 6 s covers both in sequence plus publishing the control fallback.
const PORTAL_STOP_TIMEOUT: Duration = Duration::from_secs(6);

fn banner(args: &Args, resolved: &Resolved) {
    let sock = args
        .backend
        .as_ref()
        .map(|b| b.describe())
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
                "  finish setup in Myna Settings to bind {}; dictation stays off until setup completes.",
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

fn exe_path() -> String {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.to_str().map(String::from))
        .unwrap_or_else(|| "myna-desktop".to_string())
}

/// The command a desktop shortcut should invoke to poke the daemon. Under
/// snap confinement `current_exe` is a *revisioned* path that goes stale on
/// refresh — use the stable `/snap/bin/<instance>.toggle` entry instead.
fn toggle_command() -> String {
    if let Ok(instance) = std::env::var("SNAP_INSTANCE_NAME") {
        if !instance.is_empty() {
            return format!("/snap/bin/{instance}.toggle");
        }
    }
    format!("{} --toggle", exe_path())
}

/// `--install-shortcut <accel>`: FALLBACK for desktops without the
/// GlobalShortcuts portal. Binds a GNOME custom keybinding to the toggle,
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
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config")
        });
    let database = config.join("dconf/user");
    if let Err(e) = std::fs::File::open(&database) {
        eprintln!(
            "cannot read {}: {e} - not touching keybindings.",
            database.display()
        );
        eprintln!("bind one by hand: Settings > Keyboard > Custom Shortcuts > `{command}`");
        return ExitCode::FAILURE;
    }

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

/// `text` as a GVariant string literal, as `dconf write` takes it.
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
fn print_status(args: &Args) -> ExitCode {
    let rt = match cli_runtime() {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("cannot start async runtime: {e}");
            return ExitCode::FAILURE;
        }
    };
    // Asked before the settings table: the mode in force depends on it.
    let provider = args.backend.as_ref().map(BackendSocket::resolve);
    let caps = match &provider {
        Some(Ok(provider)) => {
            Some(rt.block_on(myna_orchestrator::query_capabilities(&provider.socket)))
        }
        _ => None,
    };
    let backend_streams = match &caps {
        Some(Ok(caps)) => caps.streaming,
        _ => None,
    };

    let store = myna_core::settings::Store::open();
    let settings = myna_core::Settings::load();
    let resolved = Resolved::new(args, &settings, backend_streams);

    println!(
        "settings   {} ({})",
        myna_core::settings::SCHEMA_ID,
        match store {
            Some(_) => "schema installed",
            // The daemon reads defaults in this state, so say so here rather
            // than printing those defaults as if they were someone's choice.
            None => "schema NOT installed - every value below is the built-in default",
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

    println!("\nbackend");
    match args.backend.as_ref().zip(provider) {
        None => println!(
            "  {:<15} (none - pass --socket or --backend-dir)",
            "configured"
        ),
        Some((backend, provider)) => {
            println!("  {:<15} {}", "configured", backend.describe());
            match provider {
                Ok(provider) => {
                    if let Some(name) = &provider.snap_name {
                        println!("  {:<15} {name}", "provider");
                    }
                    println!("  {:<15} {}", "resolves to", provider.socket.display());
                    // The share names the snap, not the model it serves, so
                    // ask the backend itself (T24 capabilities discovery).
                    #[expect(
                        clippy::expect_used,
                        reason = "caps is populated whenever provider is Ok"
                    )]
                    let caps = caps.expect("asked whenever the provider resolved");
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
                    // The share is a bind mount inside the snap's namespace,
                    // so an unconfined `--status` cannot see the socket a
                    // perfectly healthy packaged daemon is using. Say that,
                    // rather than reporting someone else's working setup as
                    // broken.
                    if std::env::var_os("SNAP").is_none()
                        && backend.describe().starts_with("/var/snap/")
                    {
                        println!(
                            "  {:<15} (a content share is only visible inside the snap - \
                             `myna.status` reports what the daemon sees)",
                            ""
                        );
                    }
                }
            }
        }
    }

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
    ExitCode::SUCCESS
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
    if let Ok(dir) = std::env::var("MYNA_DESKTOP_LOCALEDIR") {
        if !dir.is_empty() {
            orchestrator = orchestrator.push(dir.clone());
            desktop = desktop.push(dir);
        }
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

    if args.backend.is_none() {
        eprintln!("--socket or --backend-dir is required to run the daemon\n\n{USAGE}");
        return ExitCode::FAILURE;
    }

    // Everything resolvable, resolved once: flags, then the user's settings,
    // then the built-in.
    let settings = myna_core::Settings::load();
    let resolved = Resolved::new(&args, &settings, None);
    myna_core::info_log!(
        "settings",
        "activation {:?}, language {}, preedit {} ({})",
        resolved.activation,
        resolved.language.as_deref().unwrap_or("(backend default)"),
        resolved.preedit,
        preedit_reason(args.preedit, resolved.mode.effective())
    );

    run_headless(args, resolved)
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
/// base template only covers cgroup v1, so confined that is four AppArmor
/// denials per process before falling back to the affinity mask it wanted
/// anyway. Naming the number removes the probe, and two is the right number on
/// its own terms: everything here waits on something else (the
/// backend socket, IBus, PipeWire), and blocking work has its own pool.
fn daemon_runtime() -> std::io::Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
}

/// Default path: desktop-notification feedback (no focus-perturbing window).
fn run_headless(args: Args, resolved: Resolved) -> ExitCode {
    let rt = match daemon_runtime() {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("cannot start async runtime: {e}");
            return ExitCode::FAILURE;
        }
    };
    let handles = Handles::new(&resolved);
    if args.no_dbus {
        rt.block_on(run_controller(
            args,
            resolved,
            NotifyIndicator::new(),
            Readiness::new(),
            None,
            None,
            handles,
        ))
    } else {
        rt.block_on(run_headless_dbus(args, resolved, handles))
    }
}

/// The default indicator path: serve `com.canonical.Myna.Dictation` and publish through
/// it (feature 004 — the HUD consumes it). Falls back to desktop
/// notifications when the session bus is unreachable or the name can't be
/// owned, and dynamically suppresses the notification fallback while any HUD
/// client is registered via `RegisterClient` (the `myna-hud`
/// `com.canonical.Myna.Hud` singletons). `--no-dbus` forces the notification
/// path.
async fn run_headless_dbus(args: Args, resolved: Resolved, mut handles: Handles) -> ExitCode {
    let served = ZbusBus::serve_with(
        Some(handles.trigger.poke()),
        handles.sounds.previewer(),
        Some(handles.rescan.clone()),
        Some(handles.clipboard.clone()),
        Some(handles.files.clone()),
        Some(handles.activity.clone()),
        Some(handles.captions.clone()),
        Some(handles.binding.clone()),
    );
    match served.await {
        Ok(bus) => {
            let clients = bus.client_registry();
            let bus_lost = bus.lost().boxed();
            let readiness = Readiness::new();
            let service = DictationService::new(bus);
            let dbus_indicator = DbusIndicator::new(service.bus(), readiness.clone())
                .activity(handles.activity.clone());
            if let Some(out) = handles.activity_out.take() {
                myna_desktop::activity::publish(handles.activity.clone(), out, service.bus());
            }
            let notify = NotifyIndicator::new();
            let indicator = DynamicIndicator::new(dbus_indicator, notify, clients);
            let pump_bus = service.bus();
            eprintln!("serving com.canonical.Myna.Dictation on the session bus");
            run_controller(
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
            eprintln!("  (the first owner keeps the hotkey; this instance will not receive presses while it lives — stop it first, or use --no-dbus for an intentional second instance)");
            run_controller(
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
            eprintln!("   server surviving logout; fix with: export DBUS_SESSION_BUS_ADDRESS=unix:path=$XDG_RUNTIME_DIR/bus)");
            run_controller(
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

#[cfg(test)]
mod tests {
    use super::*;
    use myna_desktop::Trigger;

    #[test]
    fn a_setup_records_from_the_microphone_it_picked() {
        use myna_core::graphs::{Graph, Source};
        let mut picked = Graph::new("g", "G", vec![]);
        picked.source = Source::Mic {
            node: "usb-b".into(),
        };
        assert_eq!(
            press_microphone(None, Some(&picked)).as_deref(),
            Some("usb-b")
        );
        assert_eq!(
            press_microphone(Some("dbg"), Some(&picked)).as_deref(),
            Some("dbg")
        );
        let default = Graph::new("d", "D", vec![]);
        assert_eq!(press_microphone(None, Some(&default)), None);
        assert_eq!(press_microphone(None, None), None);
    }

    fn tmpdir(tag: &str) -> PathBuf {
        let base = std::env::temp_dir().join(format!(
            "myna-i18n-init-{tag}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        drop(std::fs::remove_dir_all(&base));
        std::fs::create_dir_all(&base).expect("tmpdir");
        base
    }

    /// Write a real gettext catalog from a `.po` source using the system
    /// `msgfmt`, so the test exercises the exact lookup path a shipped
    /// `.mo` would. Skips (returns false) when `msgfmt` is unavailable.
    fn compile_po(
        msgfmt: &str,
        po_dir: &std::path::Path,
        domain: &str,
        translations: &[(&str, &str)],
    ) -> bool {
        let po = po_dir.join(format!("{domain}.po"));
        let mut content = String::from(
            "msgid \"\"\nmsgstr \"\"\n\"Content-Type: text/plain; charset=UTF-8\\n\"\n\n",
        );
        for (id, s) in translations {
            let id_esc = id.replace('\\', "\\\\").replace('"', "\\\"");
            let s_esc = s.replace('\\', "\\\\").replace('"', "\\\"");
            content.push_str(&format!("msgid \"{id_esc}\"\nmsgstr \"{s_esc}\"\n\n"));
        }
        std::fs::create_dir_all(po_dir).expect("create po dir");
        std::fs::write(&po, content).expect("write po");

        let mo_dir = po_dir
            .parent()
            .expect("mo dir")
            .join("locale")
            .join("it")
            .join("LC_MESSAGES");
        std::fs::create_dir_all(&mo_dir).expect("create mo dir");
        let mo = mo_dir.join(format!("{domain}.mo"));
        Command::new(msgfmt)
            .arg(&po)
            .arg("-o")
            .arg(&mo)
            .status()
            .map(|status| status.success())
            .unwrap_or(false)
    }

    fn save_env(keys: &[&'static str]) -> Vec<(&'static str, Option<std::ffi::OsString>)> {
        keys.iter().map(|k| (*k, std::env::var_os(k))).collect()
    }

    fn restore_env(saved: &[(&'static str, Option<std::ffi::OsString>)]) {
        for (key, value) in saved {
            match value {
                Some(value) => std::env::set_var(key, value),
                None => std::env::remove_var(key),
            }
        }
    }

    /// Build a `it_IT.UTF-8` locale into `dir` without touching the system
    /// (test-only plumbing; the app never sets LOCPATH). Returns false when
    /// `localedef` is unavailable, so the test can skip on minimal hosts.
    fn build_locale_into(dir: &std::path::Path) -> bool {
        std::fs::create_dir_all(dir).expect("locale parent dir");
        Command::new("localedef")
            .args(["--no-archive", "-i", "it_IT", "-f", "UTF-8"])
            .arg(dir.join("it_IT.UTF-8"))
            .status()
            .map(|status| status.success())
            .unwrap_or(false)
    }

    /// init_i18n mutates process-global gettext state (locale, domain
    /// bindings, textdomain) and the test env, so run these serially.
    static I18N_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// The regression: the snap sets no MYNA_DESKTOP_LOCALEDIR, so both
    /// catalogs must be found by real gettext through the default data dirs
    /// (`XDG_DATA_DIRS`) — the same way the desktop catalog already works.
    #[test]
    fn both_domains_load_through_default_data_dirs() {
        let _guard = I18N_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let base = tmpdir("xdg");
        let msgfmt = std::env::var("MSGGFMT").unwrap_or_else(|_| "msgfmt".into());
        if !build_locale_into(&base.join("locales")) {
            eprintln!("skipping: localedef could not build it_IT.UTF-8");
            return;
        }
        if !compile_po(
            &msgfmt,
            &base.join("po"),
            "myna-desktop",
            &[("Listening", "IT-LISTENING")],
        ) {
            eprintln!("skipping: msgfmt could not compile the catalogs");
            return;
        }
        if !compile_po(
            &msgfmt,
            &base.join("po"),
            myna_orchestrator::i18n::GETTEXT_DOMAIN,
            &[("Model not reachable", "IT-REACH")],
        ) {
            eprintln!("skipping: msgfmt could not compile the catalogs");
            return;
        }

        let data_dir = base.join("share");
        // compile_po writes <domain>.mo into <base>/locale/<lang>/LC_MESSAGES/;
        // move that locale tree under the data dir so XDG_DATA_DIRS resolves it
        // exactly as a packaged snap would.
        std::fs::create_dir_all(&data_dir).expect("data dir");
        std::fs::rename(base.join("locale"), data_dir.join("locale")).expect("move locale tree");

        // LANGUAGE too, and it is not optional: gettext ranks it above LANG,
        // and a GNOME session sets it (`en_GB:en` here). Left in place the
        // catalog lookup asks for English, finds no `locale/en*`, and the
        // assertion below fails - on a developer's desktop only, never in a
        // container where nothing sets it.
        let saved = save_env(&[
            "LANG",
            "LANGUAGE",
            "LC_ALL",
            "LC_MESSAGES",
            "LOCPATH",
            "XDG_DATA_DIRS",
        ]);
        std::env::set_var("LANG", "it_IT.UTF-8");
        std::env::remove_var("LANGUAGE");
        std::env::remove_var("LC_ALL");
        std::env::remove_var("LC_MESSAGES");
        std::env::set_var("LOCPATH", base.join("locales"));
        std::env::set_var("XDG_DATA_DIRS", &data_dir);

        init_i18n();

        assert_eq!(
            gettextrs::gettext("Listening"),
            "IT-LISTENING",
            "the desktop domain inits last, so plain gettext() hits its catalog"
        );
        assert_eq!(
            myna_orchestrator::i18n::tr("Model not reachable"),
            "IT-REACH",
            "the orchestrator catalog is reached through the same data dirs"
        );

        restore_env(&saved);
    }

    fn args(v: &[&str]) -> std::iter::Peekable<impl Iterator<Item = String>> {
        v.iter()
            .map(|s| s.to_string())
            .collect::<Vec<_>>()
            .into_iter()
            .peekable()
    }

    #[test]
    fn install_shortcut_requires_accel() {
        // Missing accel must fail — no default.
        let result = parse_args_from(args(&["--install-shortcut"]));
        assert!(
            result.is_err(),
            "--install-shortcut without accel should fail"
        );
        assert!(result
            .unwrap_err()
            .contains("--install-shortcut needs a value"));
    }

    #[test]
    fn install_shortcut_with_accel_succeeds() {
        let result = parse_args_from(args(&["--install-shortcut", "<Super>t"]));
        assert!(
            result.is_ok(),
            "--install-shortcut with accel should succeed"
        );
        assert_eq!(
            result.unwrap().install_shortcut,
            Some("<Super>t".to_string())
        );
    }

    #[test]
    fn install_shortcut_accel_not_consumed_as_next_flag() {
        // Accel that looks like a flag (starts with '-') should still be accepted
        // because --install-shortcut always consumes the next arg.
        let result = parse_args_from(args(&["--install-shortcut", "--not-a-flag"]));
        assert!(result.is_ok());
        assert_eq!(
            result.unwrap().install_shortcut,
            Some("--not-a-flag".to_string())
        );
    }

    // ── resolved-not-asked switches ─────────────────────────────────────────

    #[test]
    fn activation_defaults_to_unforced() {
        // No activation flag must stay `None` so `Resolved` — not the parser —
        // decides, and the same argv resolves differently packaged vs not.
        let a = parse_args_from(args(&["--socket", "/tmp/x.sock"])).unwrap();
        assert_eq!(a.activation, None);
    }

    #[test]
    fn activation_flags_choose_the_path() {
        let portal = parse_args_from(args(&["--socket", "/tmp/x.sock", "--portal"])).unwrap();
        assert_eq!(portal.activation, Some(Activation::Portal));
        let control = parse_args_from(args(&["--socket", "/tmp/x.sock", "--control"])).unwrap();
        assert_eq!(control.activation, Some(Activation::Control));
    }

    /// Settings as they read on a machine where nobody set anything.
    fn unset() -> myna_core::Settings {
        myna_core::Settings::default()
    }

    fn resolved(args: &Args, settings: &myna_core::Settings) -> Resolved {
        Resolved::new(args, settings, None)
    }

    fn resolved_with(
        args: &Args,
        settings: &myna_core::Settings,
        backend_streams: Option<bool>,
    ) -> Resolved {
        Resolved::new(args, settings, backend_streams)
    }

    #[test]
    fn activation_defaults_to_the_portal() {
        let a = Args::default();
        assert_eq!(resolved(&a, &unset()).activation, Activation::Portal);
        // An explicit flag always wins over the default.
        let forced = Args {
            activation: Some(Activation::Stdin),
            ..Default::default()
        };
        assert_eq!(resolved(&forced, &unset()).activation, Activation::Stdin);
        let fallback = Args {
            activation: Some(Activation::Control),
            ..Default::default()
        };
        assert_eq!(
            resolved(&fallback, &unset()).activation,
            Activation::Control
        );
    }

    /// Unlike `language`, vocabulary has no argv override - it flows straight
    /// from settings into `Resolved` and then into the live cell.
    #[test]
    fn vocabulary_flows_from_settings_into_resolved_and_live() {
        let settings = myna_core::Settings {
            vocabulary: vec!["kernel".into(), "Siobhan".into()],
            ..Default::default()
        };
        let r = resolved(&Args::default(), &settings);
        assert_eq!(
            r.vocabulary,
            vec!["kernel".to_string(), "Siobhan".to_string()]
        );
        let live = LiveSettings::new(&r, Live::default());
        assert_eq!(live.vocabulary.get(), r.vocabulary);
    }

    #[test]
    fn a_vocabulary_change_reaches_the_live_cell() {
        let live = LiveSettings::new(&resolved(&Args::default(), &unset()), Live::default());
        assert!(live.vocabulary.get().is_empty());
        let changed = myna_core::Settings {
            vocabulary: vec!["Siobhan".into()],
            ..Default::default()
        };
        live.apply(&resolved(&Args::default(), &changed), "test");
        assert_eq!(live.vocabulary.get(), vec!["Siobhan".to_string()]);
    }

    #[test]
    fn a_press_runs_the_setup_the_poke_named() {
        let poke = ControlTrigger::new().poke();
        let settings = myna_core::Settings {
            processing: myna_core::graphs::Graphs::shipped(),
            ..Default::default()
        };
        let live = LiveSettings::new(&resolved(&Args::default(), &settings), Live::default())
            .with_requested(poke.requested());
        let id = |live: &LiveSettings| live.press_graph().map(|c| c.id);
        assert_eq!(
            id(&live).as_deref(),
            Some(myna_core::graphs::DEFAULT_PRESET)
        );
        poke.poke_setup(Some("clean-and-tidy".into()));
        assert_eq!(id(&live).as_deref(), Some("clean-and-tidy"));
        poke.poke();
        assert_eq!(
            id(&live).as_deref(),
            Some(myna_core::graphs::DEFAULT_PRESET)
        );
    }

    #[test]
    fn a_flag_beats_the_setting() {
        let a = Args {
            language: Some("de".into()),
            activation: Some(Activation::Stdin),
            ..Default::default()
        };
        let settings = myna_core::Settings {
            language: Some("en".into()),
            ..Default::default()
        };
        let r = resolved(&a, &settings);
        assert_eq!(r.language.as_deref(), Some("de"));
        assert_eq!(r.activation, Activation::Stdin);
        assert_eq!(
            resolved(&Args::default(), &settings).language.as_deref(),
            Some("en")
        );
    }

    /// Only a toggle activation gets the policy: the debug stdin trigger is
    /// a hold in disguise. The portal and control socket both toggle.
    #[test]
    fn auto_stop_follows_the_activation_shape() {
        assert_eq!(
            resolve_auto_stop(Activation::Portal, 30),
            AutoStop::toggle(Duration::from_secs(30))
        );
        assert_eq!(
            resolve_auto_stop(Activation::Control, 0),
            AutoStop::toggle(Duration::ZERO)
        );
        assert_eq!(resolve_auto_stop(Activation::Stdin, 30), AutoStop::off());
        let a = Args {
            activation: Some(Activation::Portal),
            ..Default::default()
        };
        let settings = myna_core::Settings {
            silence_timeout: 45,
            ..Default::default()
        };
        assert_eq!(
            resolved(&a, &settings).auto_stop,
            AutoStop::toggle(Duration::from_secs(45))
        );
    }

    /// Turning sounds off in Settings silences the next cue, no restart.
    #[test]
    fn a_sounds_change_reaches_the_live_cell() {
        let live = LiveSettings::new(&resolved(&Args::default(), &unset()), Live::default());
        assert!(live.sounds.get(), "sounds are on out of the box");
        let off = myna_core::Settings {
            sounds: false,
            ..Default::default()
        };
        live.settings_changed(&Args::default(), &off);
        assert!(!live.sounds.get());
    }

    /// A set picked in Settings reaches the cell the player reads at each
    /// cue: the one the daemon handed it, not a copy.
    #[test]
    fn a_sound_set_change_reaches_the_players_cell() {
        let player_reads = Live::new(SoundSet::Myna);
        let live = LiveSettings::new(&resolved(&Args::default(), &unset()), player_reads.clone());
        let hum = myna_core::Settings {
            sound_set: SoundSet::Hum,
            ..Default::default()
        };
        live.settings_changed(&Args::default(), &hum);
        assert_eq!(player_reads.get(), SoundSet::Hum);
    }

    /// A settings change lands in the live cell the controller reads, and an
    /// unchanged resolution leaves it (and the journal) alone.
    #[test]
    fn a_silence_timeout_change_reaches_the_live_cell() {
        let a = Args {
            activation: Some(Activation::Control),
            ..Default::default()
        };
        let live = LiveSettings::new(&resolved(&a, &unset()), Live::default());
        assert_eq!(
            live.auto_stop.get(),
            AutoStop::toggle(Duration::from_secs(
                myna_core::settings::DEFAULT_SILENCE_TIMEOUT_SECS.into()
            ))
        );
        let changed = myna_core::Settings {
            silence_timeout: 5,
            ..Default::default()
        };
        live.apply(&resolved(&a, &changed), "test");
        assert_eq!(
            live.auto_stop.get(),
            AutoStop::toggle(Duration::from_secs(5))
        );
        live.apply(&resolved(&a, &changed), "test");
        assert_eq!(
            live.auto_stop.get(),
            AutoStop::toggle(Duration::from_secs(5))
        );
    }

    #[test]
    fn conflicting_activation_flags_are_rejected() {
        // Last-one-wins would make `--control --stdin` look like it worked.
        let err = parse_args_from(args(&["--control", "--stdin", "--socket", "/tmp/x.sock"]))
            .unwrap_err();
        assert!(err.contains("conflicting activation flags"), "{err}");
        // Repeating the same flag is harmless, not a conflict.
        assert!(
            parse_args_from(args(&["--control", "--control", "--socket", "/tmp/x.sock"])).is_ok()
        );
    }

    #[test]
    fn dbus_is_the_default_and_no_dbus_opts_out() {
        // The bus is served unless explicitly refused: it degrades to
        // notifications on its own, so there is nothing for a user to choose.
        assert!(
            !parse_args_from(args(&["--socket", "/tmp/x.sock"]))
                .unwrap()
                .no_dbus
        );
        assert!(
            parse_args_from(args(&["--no-dbus", "--socket", "/tmp/x.sock"]))
                .unwrap()
                .no_dbus
        );
        // The old `--dbus` spelling is gone, not silently accepted.
        assert!(parse_args_from(args(&["--dbus", "--socket", "/tmp/x.sock"])).is_err());
    }

    /// `--status` reports *which* plane won, so the attribution has to be the
    /// same order `Resolved` applies - a status line that says "settings"
    /// where a flag actually won is worse than no status line.
    #[test]
    fn the_reported_source_follows_the_precedence() {
        assert_eq!(source(true, true), "flag");
        assert_eq!(source(false, true), "settings");
        assert_eq!(source(false, false), "built-in");
    }

    #[test]
    fn the_shortcut_joins_the_custom_keybindings_once() {
        let entry = "/k/myna/";
        for unset in ["", "[]", "@as []"] {
            assert_eq!(custom_keybindings_with(unset, entry), "['/k/myna/']");
        }
        assert_eq!(
            custom_keybindings_with("['/k/custom0/']", entry),
            "['/k/myna/', '/k/custom0/']"
        );
        let bound = "['/k/custom0/', '/k/myna/']";
        assert_eq!(custom_keybindings_with(bound, entry), bound);
    }

    #[test]
    fn dconf_values_are_quoted_strings() {
        assert_eq!(gvariant_string("<Super>t"), "'<Super>t'");
        assert_eq!(
            gvariant_string(r"/opt/it's\myna --toggle"),
            r"'/opt/it\'s\\myna --toggle'"
        );
    }

    #[test]
    fn status_is_a_subcommand_not_a_daemon_flag() {
        // It must parse without --socket/--backend-dir: the state worth
        // reporting includes "no backend configured".
        assert!(parse_args_from(args(&["--status"])).unwrap().status);
        assert!(!parse_args_from(args(&["--toggle"])).unwrap().status);
    }

    #[test]
    fn preedit_is_tri_state() {
        // Unset means "resolve from the persisted mode", which is distinct from
        // an explicit off — `--no-preedit` must survive a streaming tier.
        assert_eq!(
            parse_args_from(args(&["--socket", "/tmp/x.sock"]))
                .unwrap()
                .preedit,
            None
        );
        assert_eq!(
            parse_args_from(args(&["--preedit", "--socket", "/tmp/x.sock"]))
                .unwrap()
                .preedit,
            Some(true)
        );
        assert_eq!(
            parse_args_from(args(&["--no-preedit", "--socket", "/tmp/x.sock"]))
                .unwrap()
                .preedit,
            Some(false)
        );
    }

    #[test]
    fn forced_preedit_overrides_the_mode() {
        // Overrides must not consult settings state at all - that is what
        // makes them usable for debugging on any machine.
        assert!(resolve_preedit(Some(true), myna_core::StreamingMode::Batch));
        assert!(!resolve_preedit(
            Some(false),
            myna_core::StreamingMode::Streaming
        ));
    }

    #[test]
    fn with_no_choice_preedit_follows_the_backend() {
        let a = Args::default();
        assert!(resolved_with(&a, &unset(), Some(true)).preedit);
        assert!(!resolved_with(&a, &unset(), Some(false)).preedit);
        assert!(resolved_with(&a, &unset(), None).preedit);
    }

    #[test]
    fn a_choice_beats_the_backend_and_a_flag_beats_both() {
        let batch = myna_core::Settings {
            streaming_mode: Some(myna_core::StreamingMode::Batch),
            ..Default::default()
        };
        assert!(!resolved_with(&Args::default(), &batch, Some(true)).preedit);
        let forced = Args {
            preedit: Some(true),
            ..Default::default()
        };
        assert!(resolved_with(&forced, &batch, Some(false)).preedit);
    }

    #[test]
    fn the_preedit_reason_names_what_decided_it() {
        let mode = myna_core::effective_mode(None, Some(false));
        assert_eq!(
            preedit_reason(None, mode),
            "from streaming-mode Batch, the backend's default"
        );
        assert_eq!(preedit_reason(Some(true), mode), "forced true by flag");
    }

    /// The two inputs arrive from different places; each must resolve against
    /// the other's latest value, not reset it.
    #[test]
    fn the_backend_answer_and_the_choice_resolve_together() {
        let a = Args::default();
        let live = LiveSettings::new(&resolved(&a, &unset()), Live::default());
        assert!(live.preedit.get(), "unknown backend: the schema default");

        live.backend_learned(a.preedit, Some(false));
        assert!(!live.preedit.get());

        let streaming = myna_core::Settings {
            streaming_mode: Some(myna_core::StreamingMode::Streaming),
            ..Default::default()
        };
        live.settings_changed(&a, &streaming);
        assert!(live.preedit.get(), "the choice wins");

        live.settings_changed(&a, &unset());
        assert!(
            !live.preedit.get(),
            "reset: the backend's answer still stands"
        );

        live.backend_learned(a.preedit, None);
        assert!(live.preedit.get(), "a failed query is unknown again");
    }

    #[test]
    fn a_forced_preedit_ignores_the_backend_answer() {
        let a = Args {
            preedit: Some(false),
            ..Default::default()
        };
        let live = LiveSettings::new(&resolved(&a, &unset()), Live::default());
        live.backend_learned(a.preedit, Some(true));
        assert!(!live.preedit.get());
    }

    /// A backend that answers `capabilities.query` the way `transport_ws.py`
    /// does: greeting first, then one reply. Any other opening frame (a
    /// session) is dropped.
    async fn fake_backend(streaming: Option<bool>) -> (tempdir::Dir, PathBuf) {
        use futures_util::{SinkExt, StreamExt};
        use tokio_tungstenite::tungstenite::Message;

        let dir = tempdir::Dir::new(&format!("caps-{streaming:?}"));
        let path = dir.0.join("backend.sock");
        let listener = tokio::net::UnixListener::bind(&path).unwrap();
        let reply = serde_json::to_string(&myna_core::ServerControl::Capabilities {
            data: myna_core::Capabilities {
                streaming,
                ..Default::default()
            },
        })
        .unwrap();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let reply = reply.clone();
                tokio::spawn(async move {
                    let mut ws = tokio_tungstenite::accept_async(stream).await?;
                    ws.send(Message::text(r#"{"type": "session.created"}"#))
                        .await?;
                    if let Some(Ok(Message::Text(opening))) = ws.next().await {
                        if opening.contains("capabilities.query") {
                            ws.send(Message::text(reply)).await?;
                        }
                    }
                    Ok::<_, tokio_tungstenite::tungstenite::Error>(())
                });
            }
        });
        (dir, path)
    }

    mod tempdir {
        pub(super) struct Dir(pub std::path::PathBuf);
        impl Dir {
            pub(super) fn new(tag: &str) -> Self {
                let path = std::env::temp_dir().join(format!(
                    "myna-desktop-{tag}-{}-{:?}",
                    std::process::id(),
                    std::thread::current().id()
                ));
                std::fs::create_dir_all(&path).unwrap();
                Self(path)
            }
        }
        impl Drop for Dir {
            fn drop(&mut self) {
                drop(std::fs::remove_dir_all(&self.0));
            }
        }
    }

    #[tokio::test]
    async fn a_press_asks_the_backend_whether_it_streams() {
        for streaming in [Some(true), Some(false), None] {
            let (_dir, path) = fake_backend(streaming).await;
            assert_eq!(backend_streams(&path).await, streaming);
        }
    }

    /// The wiring: a press's session asks the backend it resolved, and the
    /// answer reaches the cell the controller reads, whatever the session
    /// itself then does.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_press_session_learns_the_backend_mode() {
        let (_dir, path) = fake_backend(Some(false)).await;
        let args = Args {
            backend: Some(BackendSocket::Fixed(path)),
            ..Default::default()
        };
        let live = LiveSettings::new(&resolved(&args, &unset()), Live::default());
        assert!(live.preedit.get());
        let mut factory = make_session(
            &args,
            &live,
            Readiness::new(),
            None,
            Arc::default(),
            None,
            None,
        );
        let (events_tx, _events_rx) = mpsc::channel(16);
        let session = factory(events_tx);
        session.stop.stop();
        drop(tokio::time::timeout(Duration::from_secs(5), session.run).await);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while live.preedit.get() && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!live.preedit.get(), "the batch backend's answer landed");
    }

    /// Several models may be connected: a graph naming none runs on Myna's,
    /// as the settings hold it at the session's start; one naming its own
    /// keeps it.
    #[test]
    fn a_graph_naming_no_model_follows_myna_s_model_live() {
        let args = Args::default();
        let live = LiveSettings::new(&resolved(&args, &unset()), Live::default());
        let mut own = myna_core::graphs::Graph::new("files", "Files", Vec::new());
        own.model.snap = Some("myna-whisper".into());
        let plain = myna_core::graphs::Graph::new("d", "D", Vec::new());
        assert_eq!(live.model_for(Some(&plain)), None);
        let settings = myna_core::Settings {
            speech_model: Some("myna-parakeet".into()),
            ..unset()
        };
        live.settings_changed(&args, &settings);
        assert_eq!(
            live.model_for(Some(&plain)).as_deref(),
            Some("myna-parakeet")
        );
        assert_eq!(live.model_for(None).as_deref(), Some("myna-parakeet"));
        assert_eq!(live.model_for(Some(&own)).as_deref(), Some("myna-whisper"));
    }

    #[tokio::test]
    async fn an_unreachable_backend_streams_unknown() {
        let dir = tempdir::Dir::new("caps-missing");
        assert_eq!(backend_streams(&dir.0.join("absent.sock")).await, None);
    }

    // Regression (manual test report, 2026-07-31): the HUD pill visibly
    // "blinked" on (re)start — recording→loading→recording published in
    // quick succession because `readiness.reset()` used to run lazily inside
    // the session's `async move` block, only once that future was first
    // polled. The controller publishes `IndicatorState::Recording`
    // *synchronously* right after `session.start()` returns (before the
    // future is ever polled), so a `ready_seen` left `true` from the
    // *previous* utterance made that first publish read `"recording"`
    // instead of the correct cold-start `"loading"`.
    //
    // `make_session`'s returned factory must reset `readiness` synchronously,
    // the moment it's called — provably before the returned `run` future is
    // ever polled/awaited.
    //
    // A press with no model to resolve resets it too: a stale `ready_seen`
    // there played the Start cue ahead of the error.
    #[test]
    fn make_session_resets_readiness_synchronously_before_run_is_polled() {
        for backend in [
            BackendSocket::Fixed(PathBuf::from("/tmp/myna-desktop-test-unused.sock")),
            BackendSocket::Search(PathBuf::from("/nonexistent/share")),
        ] {
            resets_readiness_before_run_is_polled(backend);
        }
    }

    fn resets_readiness_before_run_is_polled(backend: BackendSocket) {
        let args = Args {
            backend: Some(backend),
            ..Default::default()
        };
        let readiness = Readiness::new();
        // Simulate a previous utterance that reached Ready — the exact stale
        // state that triggered the flicker.
        readiness.note_ready();
        assert!(
            readiness.ready_seen(),
            "test setup: readiness should start warm"
        );

        let resolved = Resolved::new(&args, &myna_core::Settings::default(), None);
        let mut factory = make_session(
            &args,
            &LiveSettings::new(&resolved, Live::default()),
            readiness.clone(),
            None,
            Arc::default(),
            None,
            None,
        );
        let (events_tx, _events_rx) = mpsc::channel(1);
        // Calling the factory is synchronous; `run` below is deliberately
        // never polled/awaited, proving the reset can't be hiding inside it.
        let _session = factory(events_tx);

        assert!(
            !readiness.ready_seen(),
            "readiness must already be reset by the time session.start() \
             returns, before the controller's next set_state(Recording) \
             call — not lazily inside the unpolled session future"
        );
    }

    #[test]
    fn control_toggle_hint_asks_whether_the_daemon_is_running() {
        let hint = toggle_hint_for(Activation::Control).join(" ");
        assert!(hint.contains("--socket"), "{hint}");
    }

    #[test]
    fn the_portal_toggle_hint_asks_whether_the_daemon_is_running() {
        let hint = toggle_hint_for(Activation::Portal).join(" ");
        assert!(hint.contains("--socket"), "{hint}");
    }

    #[test]
    fn the_banner_names_the_portal_shortcut() {
        let args = Args::default();
        let resolved = resolved(&args, &unset());
        banner(&args, &resolved);
    }

    #[tokio::test]
    async fn activation_is_published_to_the_bus() {
        let fake = myna_desktop::dbus::FakeBus::new();
        let bus: SharedBus = Arc::new(tokio::sync::Mutex::new(fake.clone()));
        publish_activation(&Some(bus), "portal").await;
        assert_eq!(
            fake.property("Activation"),
            Some(PropertyValue::Str("portal".into()))
        );
        publish_activation(&None, "control").await;
    }

    async fn wait_for_toggle(path: &std::path::Path) {
        for _ in 0..200 {
            if send_toggle(path).await.is_ok() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("the control socket never came up at {}", path.display());
    }

    /// Toggle never asks for the portal binding: setup is explicit, and
    /// dictation is gated until it completes.
    #[test]
    fn a_toggle_never_asks_for_the_portal_binding() {
        let handles = Handles::new(&resolved(&Args::default(), &unset()));
        assert!(!handles.setup_ready.load(Ordering::SeqCst));
        handles.trigger.poke().poke();
        assert_eq!(
            handles.binding.phase(),
            myna_desktop::shortcut::portal::Phase::Idle
        );
        assert!(
            handles.binding.status() == myna_desktop::shortcut::portal::ShortcutStatus::Unbound
        );
    }

    #[test]
    fn control_activation_leaves_the_portal_binding_alone() {
        let args = Args {
            activation: Some(Activation::Control),
            ..Default::default()
        };
        let handles = Handles::new(&resolved(&args, &unset()));
        handles.trigger.poke().poke();
        assert_eq!(
            handles.binding.phase(),
            myna_desktop::shortcut::portal::Phase::Idle
        );
    }

    /// Both external ways out (SIGTERM/SIGINT and a lost session bus) must
    /// stop the portal task so a pending dialog is closed before exit.
    #[tokio::test]
    async fn external_exit_stops_the_portal_task() {
        for bus_loss in [false, true] {
            let binding = Binding::new();
            let mut portal = Some(PortalTask {
                binding: binding.clone(),
                handle: tokio::spawn(async {}),
            });
            let restart = Arc::new(tokio::sync::Notify::new());
            let (bus_lost, shutdown): (BoxFuture<'static, ()>, BoxFuture<'static, ()>) = if bus_loss
            {
                (
                    Box::pin(futures_util::future::ready(())),
                    Box::pin(futures_util::future::pending()),
                )
            } else {
                (
                    Box::pin(futures_util::future::pending()),
                    Box::pin(futures_util::future::ready(())),
                )
            };
            let end = finish_controller(
                futures_util::future::pending::<RunEnd>(),
                &restart,
                bus_lost,
                shutdown,
                &mut portal,
            )
            .await;
            assert_eq!(
                end,
                if bus_loss {
                    ExitCode::FAILURE
                } else {
                    ExitCode::SUCCESS
                }
            );
            assert_eq!(
                binding.phase(),
                myna_desktop::shortcut::portal::Phase::Shutdown,
                "bus_loss={bus_loss} did not stop the portal task"
            );
        }
    }

    #[tokio::test]
    async fn both_activation_paths_keep_the_control_socket() {
        let fake = myna_desktop::dbus::FakeBus::new();
        let bus: SharedBus = Arc::new(tokio::sync::Mutex::new(fake.clone()));

        let mut args = Args::default();
        let portal_path = std::env::temp_dir().join(format!(
            "myna-portal-activation-{}.sock",
            std::process::id()
        ));
        drop(std::fs::remove_file(&portal_path));
        args.control = Some(portal_path.clone());
        let mut trigger = ControlTrigger::new();
        let binding = Binding::new();
        let portal = portal_activation(&args, &Some(bus), &trigger, binding).await;
        assert_eq!(
            fake.property("Activation"),
            Some(PropertyValue::Str("control".into()))
        );
        assert_eq!(
            portal.binding.phase(),
            myna_desktop::shortcut::portal::Phase::Idle,
            "startup must not ask for the portal binding"
        );
        wait_for_toggle(&portal_path).await;
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(1), trigger.next_edge()).await,
            Ok(Some(myna_desktop::shortcut::TriggerEdge::Press))
        );
        assert_eq!(
            portal.binding.phase(),
            myna_desktop::shortcut::portal::Phase::Idle,
            "a dictation press must not ask the portal to bind"
        );
        let binding = portal.binding.clone();
        portal.stop().await;
        assert_eq!(
            binding.phase(),
            myna_desktop::shortcut::portal::Phase::Shutdown
        );
        drop(std::fs::remove_file(&portal_path));

        let control_path = std::env::temp_dir().join(format!(
            "myna-control-activation-{}.sock",
            std::process::id()
        ));
        drop(std::fs::remove_file(&control_path));
        args.control = Some(control_path.clone());
        let mut trigger = ControlTrigger::new();
        control_activation(&args, &None, &trigger).await;
        wait_for_toggle(&control_path).await;
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(1), trigger.next_edge()).await,
            Ok(Some(myna_desktop::shortcut::TriggerEdge::Press))
        );
        drop(std::fs::remove_file(&control_path));
    }
}
