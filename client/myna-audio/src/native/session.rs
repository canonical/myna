//! `PipeWire` capture loop session: daemon connection, graph source discovery,
//! poll-timer draining, application stream watching, and quiesced teardown.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use myna_core::CaptureError;
use pipewire::{
    context::ContextRc,
    core::CoreRc,
    keys,
    loop_::TimerSource,
    main_loop::MainLoopRc,
    properties::properties,
    registry::{Listener as RegistryListener, RegistryRc},
    types::ObjectType,
};

use super::continuity::{Loss, note_gaps, tail_loss};
use super::datapath::Mixer;
use super::stream::{Leg, LegCtx, LegOpener, close_leg};
use super::supervisor::{
    Ending, Phase, Supervisor, final_ending, no_source_message, target_matches,
};
use crate::backend::{CaptureSpec, Producer, TargetKind};

/// The core's own object id, and the errno `PipeWire` reports on it when the
/// daemon closes the connection: the audio service went away mid-capture.
const CORE_ID: u32 = 0;
const EPIPE: i32 = 32;

/// How often the loop thread drains the realtime ring and checks the
/// `StopHandle` and the phase deadline: at most this much latency on each
/// chunk, and well inside the ~250 ms stop/abort promptness contract (FR-012).
const POLL: Duration = Duration::from_millis(20);

/// Build loop + stream, connect, then run until stop/abort/fault. Returns the
/// terminal fault, `None` for a clean end.
pub(super) fn capture_session(
    spec: &CaptureSpec,
    producer: &Rc<RefCell<Option<Producer>>>,
    remote: Option<&str>,
) -> Option<CaptureError> {
    let main_loop = match MainLoopRc::new(None) {
        Ok(l) => l,
        Err(e) => {
            return Some(CaptureError::DeviceUnavailable(format!(
                "cannot create PipeWire loop: {e}"
            )));
        }
    };

    // Shared with the loop callbacks. Sound because every callback runs on
    // this thread (no RT_PROCESS, asserted in process). The first ending wins.
    let supervisor = Rc::new(RefCell::new(Supervisor::new(
        Instant::now(),
        spec.target.clone(),
    )));
    let ending: Rc<RefCell<Option<Ending>>> = Rc::new(RefCell::new(None));
    let end = {
        let main_loop = main_loop.clone();
        let ending = Rc::clone(&ending);
        move |why: Ending| {
            let mut slot = ending.borrow_mut();
            match (&*slot, &why) {
                (
                    Some(Ending::Fault(CaptureError::DeviceUnavailable(_))),
                    Ending::Fault(CaptureError::ServiceRestarted(_)),
                )
                | (None, _) => {
                    *slot = Some(why);
                }
                _ => {}
            }
            drop(slot);
            main_loop.quit();
        }
    };

    let mixer = Rc::new(RefCell::new(Mixer::default()));
    let legs: Rc<RefCell<Vec<(u32, Leg)>>> = Rc::default();
    let timer = attach_poll_timer(
        &main_loop,
        spec.stop.clone(),
        &supervisor,
        producer,
        &mixer,
        &legs,
        &end,
    );

    myna_core::dbg_log!("audio", "capture: connecting to PipeWire");
    let (_context, core) = match connect_core(&main_loop, remote) {
        Ok(handles) => handles,
        Err(err) => return Some(err),
    };

    if let Err(err) = verify_graph_source(&main_loop, &core, spec, &ending) {
        return err;
    }

    myna_core::dbg_log!("audio", "capture: graph checked, opening the stream");
    let _restart_watch = core
        .add_listener_local()
        .error({
            let end = end.clone();
            move |id, _seq, res, msg| {
                if id == CORE_ID && res == -EPIPE {
                    end(Ending::Fault(CaptureError::ServiceRestarted(format!(
                        "PipeWire closed the connection: {msg}"
                    ))));
                }
            }
        })
        .register();

    let opener = LegOpener {
        core: core.clone(),
        ctx: Rc::new(LegCtx {
            format: spec.format,
            role: spec.role,
            channels: spec.channels.clone(),
        }),
        app: spec.kind == TargetKind::App,
        supervisor,
        mixer: Rc::clone(&mixer),
        legs: Rc::clone(&legs),
        end,
    };

    // An application is every output stream it has, as they come and go;
    // anything else is the one node it names (or the default).
    let _app_watch = if spec.kind == TargetKind::App {
        match watch_app_streams(&core, spec.target.clone().unwrap_or_default(), &opener) {
            Ok(watch) => Some(watch),
            Err(err) => return Some(err),
        }
    } else {
        if let Err(err) = opener.open(0, spec.target.as_deref()) {
            return Some(err);
        }
        None
    };

    main_loop.run();

    // Disconnecting removes the node from the data loop under its lock, so
    // `process` has returned for good before the ring's last audio drains,
    // exactly once, ahead of the terminal outcome. The PipeWire objects drop
    // on return.
    for (_, leg) in legs.borrow_mut().drain(..) {
        leg.close();
    }
    drop(timer);
    let loss = drain_session_tail(producer, &mixer);
    let why = ending.borrow_mut().take();
    final_ending(why, loss).and_then(Ending::into_fault)
}

pub(crate) fn connect_core(
    main_loop: &MainLoopRc,
    remote: Option<&str>,
) -> Result<(ContextRc, CoreRc), CaptureError> {
    let context = ContextRc::new(main_loop, None).map_err(|e| {
        CaptureError::DeviceUnavailable(format!("cannot create PipeWire context: {e}"))
    })?;
    let core = match remote {
        Some(name) => {
            let props = properties! { *keys::REMOTE_NAME => name }.to_owned();
            context.connect_rc(Some(props))
        }
        None => context.connect_rc(None),
    }
    .map_err(|e| CaptureError::DeviceUnavailable(format!("cannot connect to PipeWire: {e}")))?;
    Ok((context, core))
}

/// No-source graph check: refuse to open a stream the graph could never
/// feed. Skipped roundtrips would be a silent empty capture (§3).
/// Returns `Err(fault)` to short-circuit `capture_session`.
fn verify_graph_source(
    main_loop: &MainLoopRc,
    core: &CoreRc,
    spec: &CaptureSpec,
    ending: &RefCell<Option<Ending>>,
) -> Result<(), Option<CaptureError>> {
    let found = graph_has_source(main_loop, core, spec.target.as_deref(), spec.kind);
    if let Some(why) = ending.borrow_mut().take() {
        return Err(why.into_fault());
    }
    match found {
        Ok(true) => Ok(()),
        Ok(false) => Err(Some(match (&spec.target, spec.kind) {
            (Some(node), TargetKind::Name) => CaptureError::MicrophoneGone(node.clone()),
            _ => CaptureError::NoSource(no_source_message(spec.target.as_deref())),
        })),
        Err(e) => Err(Some(e)),
    }
}

/// Poll timer: drains the realtime ring, and observes stop, abort and the
/// phase deadlines in every phase, from discovery on (FR-012, SC-009).
fn attach_poll_timer<'a, F: Fn(Ending) + Clone + 'static>(
    main_loop: &'a MainLoopRc,
    stop: myna_core::StopHandle,
    supervisor: &Rc<RefCell<Supervisor>>,
    producer: &Rc<RefCell<Option<Producer>>>,
    mixer: &Rc<RefCell<Mixer>>,
    legs: &Rc<RefCell<Vec<(u32, Leg)>>>,
    end: &F,
) -> TimerSource<'a> {
    let timer = main_loop.loop_().add_timer({
        let supervisor = Rc::clone(supervisor);
        let end = end.clone();
        let producer = Rc::clone(producer);
        let mixer = Rc::clone(mixer);
        let legs = Rc::clone(legs);
        move |_| {
            let now = Instant::now();
            let dead: Vec<u32> = legs
                .borrow()
                .iter()
                .filter(|(_, leg)| leg.dead.get())
                .map(|(id, _)| *id)
                .collect();
            for id in dead {
                close_leg(&legs, &mixer, id);
            }
            if let Some(producer) = producer.borrow_mut().as_mut() {
                let drained = mixer.borrow_mut().run(producer);
                note_gaps(drained.gaps);
                if drained.delivered {
                    if supervisor.borrow().phase != Phase::Capturing {
                        myna_core::dbg_log!("audio", "capture: first audio");
                    }
                    supervisor.borrow_mut().delivered(now);
                }
                if drained.abandoned {
                    // Consumer gone (abort) → end promptly (FR-011).
                    end(Ending::Clean);
                }
                if let Some(loss) = drained.loss {
                    end(Ending::Fault(loss.into_error()));
                }
            }
            if let Some(why) = supervisor.borrow().tick(now, stop.is_stopped()) {
                end(why);
            }
        }
    });
    drop(timer.update_timer(Some(POLL), Some(POLL)).into_result());
    timer
}

fn watch_app_streams<F: Fn(Ending) + Clone + 'static>(
    core: &CoreRc,
    name: String,
    opener: &LegOpener<F>,
) -> Result<(RegistryRc, RegistryListener), CaptureError> {
    let registry = core.get_registry_rc().map_err(|e| {
        CaptureError::DeviceUnavailable(format!("cannot get PipeWire registry: {e}"))
    })?;
    let listener = registry
        .add_listener_local()
        .global({
            let opener = opener.clone();
            move |global| {
                if global.type_ != ObjectType::Node || opener.mixer.borrow().holds(global.id) {
                    return;
                }
                let Some(props) = &global.props else { return };
                if !target_matches(TargetKind::App, &name, |k| props.get(k)) {
                    return;
                }
                if let Some(serial) = props.get("object.serial")
                    && let Err(err) = opener.open(global.id, Some(serial))
                {
                    myna_core::dbg_log!("audio", "app stream {} failed to open: {err}", global.id);
                }
            }
        })
        .global_remove({
            let legs = Rc::clone(&opener.legs);
            let mixer = Rc::clone(&opener.mixer);
            move |id| close_leg(&legs, &mixer, id)
        })
        .register();
    Ok((registry, listener))
}

fn drain_session_tail(
    producer: &RefCell<Option<Producer>>,
    mixer: &RefCell<Mixer>,
) -> Option<Loss> {
    producer.borrow_mut().as_mut().and_then(|producer| {
        let mut mixer = mixer.borrow_mut();
        // No audio can repay a deficit now, so the confirmation window that
        // defers one mid-capture would never run out: read it here or never.
        let drained = mixer.run(producer);
        note_gaps(drained.gaps);
        drained.loss.or_else(|| tail_loss(mixer.unconfirmed()))
    })
}

/// Roundtrip the registry once and report whether the graph has a usable
/// capture source: any real `Audio/Source` (the device-enumeration mapping),
/// or — with an explicit target — a node with that `node.name`. Runs the loop
/// for a single core sync (milliseconds); globals from the initial roundtrip
/// are the complete current graph.
fn graph_has_source(
    main_loop: &MainLoopRc,
    core: &CoreRc,
    target: Option<&str>,
    kind: TargetKind,
) -> Result<bool, CaptureError> {
    let registry = core.get_registry_rc().map_err(|e| {
        CaptureError::DeviceUnavailable(format!("cannot get PipeWire registry: {e}"))
    })?;
    let found = Rc::new(Cell::new(false));
    let _listener = registry
        .add_listener_local()
        .global({
            let found = Rc::clone(&found);
            let target = target.map(str::to_string);
            move |global| {
                if global.type_ != ObjectType::Node {
                    return;
                }
                let Some(props) = &global.props else { return };
                let hit = match &target {
                    Some(t) => target_matches(kind, t, |k| props.get(k)),
                    None => crate::devices::map_input_device(|k| props.get(k)).is_some(),
                };
                if hit {
                    found.set(true);
                }
            }
        })
        .register();

    let seq = core
        .sync(0)
        .map_err(|e| CaptureError::Backend(format!("cannot sync PipeWire core: {e}")))?;
    let _core_listener = core
        .add_listener_local()
        .done({
            let main_loop = main_loop.clone();
            move |_id, done_seq| {
                if done_seq == seq {
                    main_loop.quit();
                }
            }
        })
        .error({
            let main_loop = main_loop.clone();
            move |_id, _seq, _res, _msg| main_loop.quit()
        })
        .register();
    main_loop.run();
    Ok(found.get())
}
