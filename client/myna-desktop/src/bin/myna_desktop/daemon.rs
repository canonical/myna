//! Daemon service wiring, D-Bus publishers, and controller run loop.

use std::sync::Arc;
use std::time::Duration;

/// The most capture goes on after the stop press: the last word is often
/// still being said as the key comes up.
const STOP_TAIL: Duration = Duration::from_millis(250);

/// The tail ends once the input has been quiet this long, and does not start
/// at all when it already had been at the press.
const STOP_QUIET: Duration = Duration::from_millis(100);

/// The environment's milliseconds for `name`, or `default`: the lab runs a
/// control without the tail (`MYNA_STOP_TAIL_MS=0`) and with the whole of it
/// (`MYNA_STOP_QUIET_MS=0`).
fn env_ms(name: &str, default: Duration) -> Duration {
    std::env::var(name)
        .ok()
        .and_then(|ms| ms.parse().ok())
        .map_or(default, Duration::from_millis)
}

use futures_util::future::{BoxFuture, FutureExt};
use tokio::sync::mpsc;

use myna_desktop::dbus::{PropertyValue, SharedBus};
use myna_desktop::hold::BusDraftView;
use myna_desktop::indicator::readiness::Readiness;
use myna_desktop::inject::Injector as _;
use myna_desktop::inject::fcitx5::{self, Fcitx5Injector};
use myna_desktop::inject::framework::FrameworkInjector;
use myna_desktop::inject::lazy::{IbusConnect, LazyInjector};
use myna_desktop::process::{pipeline::Pipeline, providers};
use myna_desktop::shortcut::control::ControlTrigger;
use myna_desktop::shortcut::portal::Binding;
use myna_desktop::sound::{
    Chiming,
    player::{Player, Previewer},
};
use myna_desktop::{DesktopController, Indicator, Live, RunEnd, portal_mount};
use myna_orchestrator::StdinTrigger;
use myna_orchestrator::backend::lost;
use myna_orchestrator::backend::share::{BackendSocket, ProviderDirs};
use myna_settings::SoundSet;

use super::activation::{PortalTask, control_activation, portal_activation, shutdown_signal};
use super::session::{PressRecord, make_session, spawn_captions};
use super::settings::{Activation, LiveSettings, Resolved};
use super::{Args, banner};

/// is served, because `PreviewSounds` plays through the same player.
pub(super) struct Sounds {
    /// `None` when the player thread could not start: dictation goes on
    /// silently.
    pub(super) player: Option<Player>,
    set: Live<SoundSet>,
}

impl Sounds {
    fn spawn(resolved: &Resolved) -> Self {
        let set = Live::new(resolved.sound_set);
        let player = Player::spawn(set.clone())
            .inspect_err(|e| myna_core::info_log!("sound", "no sound player ({e}); cues are off"))
            .ok();
        Self { player, set }
    }

    pub(super) fn previewer(&self) -> Option<Previewer> {
        self.player.as_ref().map(Player::previewer)
    }
}

/// What the daemon makes before it serves the bus, because the bus's methods
/// act through it: `Toggle` pokes the trigger and `PreviewSounds` plays on the
/// player.
pub(super) struct Handles {
    pub(super) trigger: ControlTrigger,
    /// The portal path's shortcut binding, requested explicitly by Myna
    /// Settings through `RequestShortcut`; Toggle never asks for a bind.
    pub(super) binding: Binding,
    /// Whether the desktop can start the app at login, said in `Setup`.
    pub(super) autostart: myna_desktop::autostart::Autostart,
    pub(super) sounds: Sounds,
    /// What `ScanTextModels` notifies.
    pub(super) rescan: Arc<tokio::sync::Notify>,
    /// What `TakeClipboard` and `ClipboardOwned` answer for, and the
    /// pipeline's Clipboard output asks through.
    pub(super) clipboard: Arc<myna_desktop::dbus::clipboard::Broker>,
    /// What `TranscribeFile` queues and the pipeline and session run.
    pub(super) files: Arc<myna_desktop::files::FileJobs>,
    /// What the live captions say, published as `Captions`.
    pub(super) captions: myna_desktop::captions::Board,
    /// The long phases, shown and said; `activity_out` is what it
    /// publishes, taken once the bus is up.
    pub(super) activity: Arc<myna_desktop::activity::Tracker>,
    pub(super) activity_out: Option<mpsc::UnboundedReceiver<myna_desktop::activity::Out>>,
}

impl Handles {
    pub(super) fn new(resolved: &Resolved) -> Self {
        let (activity, activity_out) =
            myna_desktop::activity::Tracker::new(myna_core::activity::Timing::default());
        Self {
            activity: Arc::new(activity),
            activity_out: Some(activity_out),
            trigger: ControlTrigger::new(),
            binding: Binding::new(),
            autostart: myna_desktop::autostart::Autostart::new(),
            sounds: Sounds::spawn(resolved),
            rescan: Arc::default(),
            clipboard: Arc::default(),
            files: Arc::default(),
            captions: myna_desktop::captions::Board::keeping(Live::new(
                resolved.captions_scrollback,
            )),
        }
    }
}

/// The indicator, heard as well as seen while the `sounds` setting is on.
pub(super) fn with_sounds(
    indicator: impl Indicator + 'static,
    player: Option<Player>,
    live: &LiveSettings,
) -> Box<dyn Indicator> {
    match player {
        Some(chime) => Box::new(Chiming::new(indicator, chime, live.sounds.clone())),
        None => Box::new(indicator),
    }
}

/// Build and run the controller with the given indicator (tokio side).
///
/// Nothing here is allowed to end the process. Every boundary this composes -
/// `IBus`, the control socket, the backend - is a thing that comes and goes
/// independently of the daemon: `IBus` restarts on an input-source change, the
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
/// Why [`run_controller`] exited.
#[derive(Clone, Copy)]
pub(super) enum ControllerExit {
    TriggerClosed,
    /// SIGTERM or SIGINT.
    Terminated,
    Retired,
    BusLost,
    ModelConnected,
}

struct WiredPipelines {
    pipeline: Pipeline,
    tape: myna_desktop::tape::Tape,
    served: Live<Option<(String, String)>>,
    backend_dir: Option<ProviderDirs>,
}

#[expect(
    clippy::too_many_arguments,
    reason = "wires dictation, file, and captions pipelines from daemon startup handles"
)]
fn wire_pipelines(
    backend_socket: &BackendSocket,
    args: &Args,
    live: &LiveSettings,
    rescan: Arc<tokio::sync::Notify>,
    clipboard: Arc<myna_desktop::dbus::clipboard::Broker>,
    files: Arc<myna_desktop::files::FileJobs>,
    activity: Arc<myna_desktop::activity::Tracker>,
    captions: myna_desktop::captions::Board,
    pump_bus: Option<&SharedBus>,
    restart: &Arc<tokio::sync::Notify>,
) -> WiredPipelines {
    let backend_dir = match backend_socket {
        BackendSocket::Search(dir) => Some(dir.clone()),
        BackendSocket::Fixed(_) => None,
    };
    files.set_backend_dir(backend_dir.clone());
    // One for both pipelines, so a file's reading waits for a dictation's.
    let speaker = Arc::new(
        myna_providers::voice::VoiceSpeech::new(backend_dir.clone()).trusting(
            myna_desktop::adapters::trust(myna_desktop::adapters::current()),
        ),
    );
    let backend_watched = backend_dir.clone();
    let pipeline = Pipeline::new(
        live.graph.subscribe(),
        live.language.clone(),
        live.history.clone(),
        move || {
            backend_dir
                .as_ref()
                .map(providers::sources)
                .unwrap_or_default()
        },
    );
    let tape = myna_desktop::tape::Tape::default();
    let served = Live::new(None);
    let pipeline_clipboard = Arc::clone(&clipboard);
    let pipeline_speaker = Arc::clone(&speaker);
    let packaging = myna_desktop::adapters::current().clone();
    let pipeline = pipeline
        .packaging(packaging.clone())
        .clipboard(pipeline_clipboard)
        .activity(Arc::clone(&activity))
        .tape(tape.clone())
        .served(served.clone())
        .speaker(pipeline_speaker)
        .per_press({
            let live = live.clone();
            move || live.press_graph()
        });
    pipeline.rescan_on(rescan);
    let file_speaker = Arc::clone(&speaker);
    let file_pipeline = Pipeline::new(
        live.graph.subscribe(),
        live.language.clone(),
        live.history.clone(),
        {
            let dir = backend_watched.clone();
            move || dir.as_ref().map(providers::sources).unwrap_or_default()
        },
    )
    .packaging(packaging)
    .clipboard(clipboard)
    .speaker(file_speaker)
    .files(Arc::clone(&files))
    .activity(Arc::clone(&activity))
    .per_press({
        let live = live.clone();
        move || live.file_graph()
    });
    tokio::spawn(myna_desktop::files::serve(
        Arc::clone(&files),
        make_session(
            backend_socket.clone(),
            args,
            live,
            Readiness::new(),
            None,
            Arc::clone(restart),
            Some(files),
            None,
        ),
        file_pipeline,
        Some(activity),
    ));
    if pump_bus.is_some() {
        spawn_captions(args, live, captions, speaker);
    }
    if let Some(bus) = pump_bus {
        tokio::spawn(publish_processing(
            Arc::clone(bus),
            live.graph.subscribe(),
            pipeline.catalog(),
        ));
    }
    WiredPipelines {
        pipeline,
        tape,
        served,
        backend_dir: backend_watched,
    }
}

/// The text injection backends, and the person's `IBus` engine handed back at
/// once if the daemon before this one died with ours global.
fn text_injector() -> FrameworkInjector<Fcitx5Injector, LazyInjector> {
    tokio::spawn(myna_desktop::inject::ibus::recover_after_crash());
    FrameworkInjector::new(
        Fcitx5Injector::listen(fcitx5::default_socket_path()),
        LazyInjector::new(IbusConnect),
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "top-level daemon wiring entrypoint"
)]
pub(super) async fn run_controller(
    backend_socket: BackendSocket,
    args: Args,
    resolved: Resolved,
    indicator: impl Indicator + 'static,
    readiness: Readiness,
    pump_bus: Option<SharedBus>,
    bus_lost: Option<BoxFuture<'static, ()>>,
    handles: Handles,
) -> ControllerExit {
    let Handles {
        trigger,
        binding,
        autostart,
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
        .with_files(Arc::clone(&files))
        .with_scrollback(captions.scrollback());
    // Held for the controller's whole life, and no longer.
    let _settings_watch = live.follow(&args, pump_bus.clone());
    let restart = Arc::new(tokio::sync::Notify::new());

    let wired = wire_pipelines(
        &backend_socket,
        &args,
        &live,
        rescan,
        clipboard,
        files,
        activity,
        captions,
        pump_bus.as_ref(),
        &restart,
    );

    let injector = text_injector();
    // Every poke reaches the text input backend at once, a held key's repeats
    // too: they keep its grab's blip open while the controller is busy.
    trigger.hear(injector.activation());
    let builder = DesktopController::builder()
        .injector(injector)
        .indicator(with_sounds(indicator, sounds.player, &live))
        .session(make_session(
            backend_socket,
            &args,
            &live,
            readiness,
            pump_bus.clone(),
            Arc::clone(&restart),
            None,
            Some(PressRecord {
                tape: wired.tape,
                served: wired.served,
            }),
        ))
        .preedit(live.preedit.clone())
        .stop_tail(env_ms("MYNA_STOP_TAIL_MS", STOP_TAIL))
        .stop_quiet(env_ms("MYNA_STOP_QUIET_MS", STOP_QUIET))
        .auto_stop(live.auto_stop.clone())
        .processor(wired.pipeline);
    let builder = match &pump_bus {
        Some(bus) => builder.draft(BusDraftView::new(Arc::clone(bus))),
        None => builder,
    };
    let builder = match &wired.backend_dir {
        Some(dirs) if dirs.watch_mounts() => builder.retire_when(lost::watch(dirs.dirs())),
        _ => builder,
    };
    let builder = match portal_mount::path() {
        Some(mount) => builder.retire_when(portal_mount::watch(mount)),
        None => builder,
    };

    let mut portal = None;
    let mut controller = match resolved.activation {
        Activation::Stdin => builder.trigger(StdinTrigger::new()).build(),
        Activation::Portal => {
            portal = Some(
                portal_activation(&args, pump_bus.as_ref(), &trigger, binding, autostart).await,
            );
            builder.trigger(trigger).build()
        }
        Activation::Control => {
            control_activation(&args, pump_bus.as_ref(), &trigger).await;
            builder.trigger(trigger).build()
        }
    };

    banner(&args, &resolved);
    let bus_lost = bus_lost.unwrap_or_else(|| futures_util::future::pending().boxed());
    let exit = finish_controller(
        controller.run(),
        &restart,
        bus_lost,
        shutdown_signal(),
        portal,
    )
    .await;
    controller.shut_down().await;
    exit
}

/// Wait for the controller to end or for one of the daemon's exit conditions,
/// then stop the portal task on every path so a pending dialog is closed
/// before the process exits.
pub(super) async fn finish_controller(
    run: impl Future<Output = RunEnd>,
    restart: &tokio::sync::Notify,
    bus_lost: BoxFuture<'static, ()>,
    shutdown: impl Future<Output = ()>,
    portal: Option<PortalTask>,
) -> ControllerExit {
    let exit = tokio::select! {
        end = run => match end {
            RunEnd::TriggerClosed => ControllerExit::TriggerClosed,
            RunEnd::Retired => ControllerExit::Retired,
        },
        () = bus_lost => ControllerExit::BusLost,
        () = async {
            restart.notified().await;
            myna_clock::sleep(RESTART_GRACE).await;
        } => ControllerExit::ModelConnected,
        () = shutdown => ControllerExit::Terminated,
    };
    if let Some(portal) = portal {
        portal.stop().await;
    }
    exit
}

/// `value` as the JSON a property holds; empty, and logged, if it will not
/// serialise.
pub(super) fn property_json<T: serde::Serialize>(name: &str, value: &T) -> String {
    match serde_json::to_string(value) {
        Ok(json) => json,
        Err(err) => {
            myna_core::dbg_log!("dbus", "failed to serialize {name}: {err}");
            String::new()
        }
    }
}

/// Publish `ActiveChain`, `TextModels` and `Voices` as each changes.
pub(super) async fn publish_processing(
    bus: SharedBus,
    mut graph: tokio::sync::watch::Receiver<Option<myna_graphs::graphs::Graph>>,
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

/// Read `ModelEngines` and `Features` only when Settings asks, publishing
/// each only when it changes. No startup scan or timer contacts idle models.
pub(super) async fn publish_engines(
    bus: SharedBus,
    backend: BackendSocket,
    requests: Arc<tokio::sync::Notify>,
) {
    let mut last = (String::new(), String::new());
    loop {
        requests.notified().await;
        let found = myna_providers::engines::scan(&backend).await;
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
    }
}

/// `value` as a property's JSON; empty when it cannot be written.
pub(super) fn to_json(property: &str, value: &impl serde::Serialize) -> String {
    serde_json::to_string(value).unwrap_or_else(|err| {
        myna_core::dbg_log!("dbus", "failed to serialize {property}: {err}");
        String::new()
    })
}

/// How long the notice of a press that needs a restart shows before it.
pub(super) const RESTART_GRACE: Duration = Duration::from_secs(3);
