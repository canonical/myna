//! `PipeWire` capture stream ("leg") creation, realtime `process` callback,
//! SPA format pod construction, and teardown.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Instant;

use myna_core::CaptureError;
use pipewire::{
    keys,
    properties::properties,
    spa::{
        param::{
            ParamType,
            audio::{AudioFormat, AudioInfoRaw},
        },
        pod::{Object, Pod, Value, serialize::PodSerializer},
        utils::{Direction, SpaTypes},
    },
    stream::{Stream, StreamFlags, StreamListener, StreamRc, StreamState},
};

use super::ON_CAPTURE_LOOP;
use super::datapath::{
    DataPath, Drain, Mix, Mixer, Shared, channel_positions, realtime_ring, stream_channels,
};
use super::supervisor::{Ending, Phase, Supervisor};

/// What a stream needs from the capture that opens it.
pub(super) struct LegCtx {
    pub(super) format: myna_core::AudioFormat,
    pub(super) role: crate::backend::CaptureRole,
    pub(super) channels: Option<Vec<u8>>,
}

/// One `PipeWire` capture stream of a capture.
pub(super) struct Leg {
    stream: StreamRc,
    listeners: (StreamListener<()>, StreamListener<()>),
    /// The stream failed on its own and is to be dropped, not faulted: an
    /// application's tab closing is no fault of the capture.
    pub(super) dead: Rc<Cell<bool>>,
}

impl Leg {
    pub(super) fn close(self) {
        drop(self.stream.disconnect());
        drop(self.listeners.1);
        drop(self.listeners.0);
    }
}

/// Stream `id` is over: disconnect it and keep what it still buffered.
pub(super) fn close_leg(legs: &RefCell<Vec<(u32, Leg)>>, mixer: &RefCell<Mixer>, id: u32) {
    let leg = {
        let mut legs = legs.borrow_mut();
        legs.iter()
            .position(|(held, _)| *held == id)
            .map(|at| legs.remove(at).1)
    };
    if let Some(leg) = leg {
        leg.close();
        mixer.borrow_mut().retire(id);
    }
}

/// Shared session handles needed to open each capture stream leg.
pub(super) struct LegOpener<F> {
    pub(super) core: pipewire::core::CoreRc,
    pub(super) ctx: Rc<LegCtx>,
    pub(super) app: bool,
    pub(super) supervisor: Rc<RefCell<Supervisor>>,
    pub(super) mixer: Rc<RefCell<Mixer>>,
    pub(super) legs: Rc<RefCell<Vec<(u32, Leg)>>>,
    pub(super) end: F,
}

impl<F: Clone> Clone for LegOpener<F> {
    fn clone(&self) -> Self {
        Self {
            core: self.core.clone(),
            ctx: Rc::clone(&self.ctx),
            app: self.app,
            supervisor: Rc::clone(&self.supervisor),
            mixer: Rc::clone(&self.mixer),
            legs: Rc::clone(&self.legs),
            end: self.end.clone(),
        }
    }
}

impl<F: Fn(Ending) + Clone + 'static> LegOpener<F> {
    /// Connect one capture stream to `target` (`None` follows the default) and
    /// feed it to the session mixer as `id`.
    pub(super) fn open(&self, id: u32, target: Option<&str>) -> Result<(), CaptureError> {
        let props = build_stream_props(&self.ctx, target);
        let stream = StreamRc::new(self.core.clone(), "myna-capture", props)
            .map_err(|e| CaptureError::Backend(format!("cannot create capture stream: {e}")))?;

        let (ring, consumer) = realtime_ring(self.ctx.format);
        let shared = Arc::new(Shared::default());
        let selection = self.ctx.channels.as_deref();
        let stream_channels = stream_channels(selection, self.ctx.format.channels);
        let dead = Rc::new(Cell::new(false));

        let path = DataPath::new(
            ring,
            Arc::clone(&shared),
            Mix::new(
                selection,
                usize::try_from(stream_channels).unwrap_or(usize::MAX),
                usize::from(self.ctx.format.channels),
            ),
            self.ctx.format.sample_rate_hz,
        );
        let listeners = self.register_listeners(&stream, target, &shared, &dead, path)?;

        let values = build_format_pod(self.ctx.format.sample_rate_hz, stream_channels, selection);
        #[expect(
            clippy::expect_used,
            reason = "PodSerializer just produced a valid SPA pod header"
        )]
        let mut params = [Pod::from_bytes(&values).expect("valid format pod")];

        // With an explicit target, forbid the reconnect/fallback that AUTOCONNECT
        // otherwise does: an unresolvable `node.name` must fault (FR-004, C4), not
        // silently capture the default device. DONT_RECONNECT drives the stream to
        // the error state, which `state_changed` turns into a terminal fault.
        let mut flags =
            StreamFlags::AUTOCONNECT | StreamFlags::MAP_BUFFERS | StreamFlags::RT_PROCESS;
        if target.is_some() {
            flags |= StreamFlags::DONT_RECONNECT;
        }

        {
            let mut supervisor = self.supervisor.borrow_mut();
            if supervisor.phase == Phase::Discovering {
                supervisor.linking(Instant::now());
            }
        }
        stream
            .connect(Direction::Input, None, flags, &mut params)
            .map_err(|e| match target {
                Some(t) => CaptureError::DeviceUnavailable(format!("cannot connect to '{t}': {e}")),
                None => CaptureError::Backend(format!("cannot connect capture stream: {e}")),
            })?;
        self.mixer.borrow_mut().add(
            id,
            Drain {
                ring: consumer,
                shared,
            },
        );
        self.legs.borrow_mut().push((
            id,
            Leg {
                stream,
                listeners,
                dead,
            },
        ));
        Ok(())
    }

    fn register_listeners(
        &self,
        stream: &StreamRc,
        target: Option<&str>,
        shared: &Arc<Shared>,
        dead: &Rc<Cell<bool>>,
        path: DataPath,
    ) -> Result<(StreamListener<()>, StreamListener<()>), CaptureError> {
        let app = self.app;
        let listener = stream
            .add_local_listener_with_user_data(())
            .state_changed({
                let end = self.end.clone();
                let target = target.map(str::to_owned);
                let supervisor = Rc::clone(&self.supervisor);
                let shared = Arc::clone(shared);
                let dead = Rc::clone(dead);
                move |_stream, _ud, _old, new| {
                    myna_core::dbg_log!("audio", "capture: stream {new:?}");
                    shared.epoch.fetch_add(1, Ordering::AcqRel);
                    if matches!(new, StreamState::Paused | StreamState::Streaming) {
                        supervisor.borrow_mut().wired();
                    }
                    if let StreamState::Error(msg) = &new {
                        if app {
                            dead.set(true);
                            return;
                        }
                        // A stream error mid-capture (e.g. the device/daemon went
                        // away) → one terminal fault, then quit (FR-010, C10).
                        let detail = match &target {
                            Some(t) => format!("PipeWire stream error on '{t}': {msg}"),
                            None => format!("PipeWire stream error: {msg}"),
                        };
                        end(Ending::Fault(CaptureError::DeviceUnavailable(detail)));
                    }
                }
            })
            .register();
        // A listener of its own: pipewire-rs lends each callback its whole
        // listener mutably, and this one runs on the data thread.
        let rt_listener = stream
            .add_local_listener_with_user_data(())
            .process(realtime_process(path))
            .register();
        match (listener, rt_listener) {
            (Ok(l), Ok(rt)) => Ok((l, rt)),
            (Err(e), _) | (_, Err(e)) => Err(CaptureError::Backend(format!(
                "cannot register stream listener: {e}"
            ))),
        }
    }
}

/// Stream properties: an audio capture stream, optionally targeting a
/// specific node by stable `node.name` (T021, `PW_KEY_TARGET_OBJECT`), or an
/// application's stream by serial.
fn build_stream_props(ctx: &LegCtx, target: Option<&str>) -> pipewire::properties::PropertiesBox {
    let mut props = properties! {
        *keys::MEDIA_TYPE => "Audio",
        *keys::MEDIA_CATEGORY => "Capture",
        *keys::MEDIA_ROLE => ctx.role.media_role(),
        *keys::NODE_NAME => ctx.role.node_name(),
    };
    if let Some(target) = target {
        props.insert(*keys::TARGET_OBJECT, target);
    }
    props
}

/// Request EXACTLY the negotiated format: S16LE at the negotiated
/// rate/channels. `PipeWire`'s graph inserts the resampler/downmixer so the
/// stream delivers this regardless of the device's native format (FR-003,
/// C2), honoring "the backend owns conversion" (§7).
fn build_format_pod(rate: u32, channels: u32, selection: Option<&[u8]>) -> Vec<u8> {
    let mut audio_info = AudioInfoRaw::new();
    audio_info.set_format(AudioFormat::S16LE);
    audio_info.set_rate(rate);
    audio_info.set_channels(channels);
    if let Some(position) = channel_positions(selection, channels) {
        audio_info.set_position(position);
    }
    let obj = Object {
        type_: SpaTypes::ObjectParamFormat.as_raw(),
        id: ParamType::EnumFormat.as_raw(),
        properties: audio_info.into(),
    };
    #[expect(
        clippy::expect_used,
        reason = "in-memory SPA pod serialization of fixed AudioInfoRaw is infallible"
    )]
    PodSerializer::serialize(std::io::Cursor::new(Vec::new()), &Value::Object(obj))
        .expect("serializing audio format pod")
        .0
        .into_inner()
}

/// The `process` callback. The `Send` bound proves at compile time that it
/// shares nothing unsynchronized with the loop thread.
fn realtime_process(mut path: DataPath) -> impl FnMut(&Stream, &mut ()) + Send + 'static {
    move |stream, ()| {
        debug_assert!(
            !ON_CAPTURE_LOOP.with(Cell::get),
            "process must run on the realtime data thread"
        );
        let mut frames = 0u64;
        while let Some(mut buffer) = stream.dequeue_buffer() {
            let Some(data) = buffer.datas_mut().first_mut() else {
                continue;
            };
            let size = usize::try_from(data.chunk().size()).unwrap_or(usize::MAX);
            let offset = usize::try_from(data.chunk().offset()).unwrap_or(usize::MAX);
            let Some(samples) = data.data() else {
                continue;
            };
            let end_at = (offset + size).min(samples.len());
            let Some(slice) = samples.get(offset.min(samples.len())..end_at) else {
                continue;
            };
            // Empty buffers are not delivery; silent PCM is.
            if !slice.is_empty() {
                frames += path.deliver(slice);
            }
        }
        if frames == 0 {
            return;
        }
        if let Ok(time) = stream.time() {
            let rate = time.rate();
            path.account(time.ticks(), (rate.num, rate.denom), frames);
        }
    }
}
