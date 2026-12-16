//! Daemon service wiring, D-Bus publishers, and controller run loop.

use std::sync::Arc;
use std::time::Duration;

use futures_util::future::{BoxFuture, FutureExt};
use tokio::sync::mpsc;

use myna_desktop::dbus::{PropertyValue, SharedBus};
use myna_desktop::hold::BusDraftView;
use myna_desktop::indicator::readiness::Readiness;
use myna_desktop::inject::Injector as _;
use myna_desktop::inject::lazy::{IbusConnect, LazyInjector};
use myna_desktop::process::{pipeline::Pipeline, providers};
use myna_desktop::shortcut::control::{ControlTrigger, listen};
use myna_desktop::sound::{
    Chiming,
    player::{Player, Previewer},
};
use myna_desktop::{DesktopController, Indicator, Live, RunEnd};
use myna_orchestrator::StdinTrigger;
use myna_orchestrator::backend::lost;
use myna_orchestrator::backend::share::BackendSocket;
use myna_settings::SoundSet;

use super::session::{PressRecord, make_session, spawn_captions};
use super::settings::{Activation, LiveSettings, Resolved};
use super::{Args, banner, control_path};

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
            sounds: Sounds::spawn(resolved),
            rescan: Arc::default(),
            clipboard: Arc::default(),
            files: Arc::default(),
            captions: myna_desktop::captions::Board::default(),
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
    Retired,
    BusLost,
    ModelConnected,
}

struct WiredPipelines {
    pipeline: Pipeline,
    tape: myna_desktop::tape::Tape,
    served: Live<Option<(String, String)>>,
    backend_dir: Option<std::path::PathBuf>,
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
    let pipeline_clipboard = Arc::clone(&clipboard);
    let pipeline_speaker = Arc::clone(&speaker);
    let pipeline = pipeline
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
            move || dir.as_deref().map(providers::sources).unwrap_or_default()
        },
    )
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
        tokio::spawn(publish_engines(Arc::clone(bus), backend_socket.clone()));
    }
    WiredPipelines {
        pipeline,
        tape,
        served,
        backend_dir: backend_watched,
    }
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
        .with_files(Arc::clone(&files));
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

    let injector = LazyInjector::new(IbusConnect);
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
        .auto_stop(live.auto_stop.clone())
        .processor(wired.pipeline);
    let builder = match &pump_bus {
        Some(bus) => builder.draft(BusDraftView::new(Arc::clone(bus))),
        None => builder,
    };
    let builder = match &wired.backend_dir {
        Some(dir) => builder.retire_when(lost::watch(dir)),
        None => builder,
    };

    let mut controller = match resolved.activation {
        Activation::Stdin => builder.trigger(StdinTrigger::new()).build(),
        Activation::Control => {
            if let Some(bus) = &pump_bus {
                bus.lock()
                    .await
                    .set_property("Activation", PropertyValue::Str("control".into()))
                    .await;
            }
            tokio::spawn(listen(control_path(&args), trigger.poke()));
            builder.trigger(trigger).build()
        }
    };

    banner(&args, &resolved);
    let bus_lost = bus_lost.unwrap_or_else(|| futures_util::future::pending().boxed());
    tokio::select! {
        end = controller.run() => match end {
            RunEnd::TriggerClosed => ControllerExit::TriggerClosed,
            RunEnd::Retired => ControllerExit::Retired,
        },
        () = bus_lost => ControllerExit::BusLost,
        () = async {
            restart.notified().await;
            tokio::time::sleep(RESTART_GRACE).await;
        } => ControllerExit::ModelConnected,
    }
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

/// How often `ModelEngines` is read again: what is free and what is loaded
/// move with the machine, and Settings shows them before a person chooses.
pub(super) const ENGINES_EVERY: Duration = Duration::from_secs(15);

/// Publish `ModelEngines` and `Features` as the connected models report
/// them, each only when it changes.
pub(super) async fn publish_engines(bus: SharedBus, backend: BackendSocket) {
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
pub(super) fn to_json(property: &str, value: &impl serde::Serialize) -> String {
    serde_json::to_string(value).unwrap_or_else(|err| {
        myna_core::dbg_log!("dbus", "failed to serialize {property}: {err}");
        String::new()
    })
}

/// How long the notice of a press that needs a restart shows before it.
pub(super) const RESTART_GRACE: Duration = Duration::from_secs(3);
