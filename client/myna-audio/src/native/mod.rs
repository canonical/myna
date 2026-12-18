//! [`PipeWireBackend`] (plan T52) — native live capture via `pipewire-rs`,
//! behind the [`CaptureBackend`] seam. No subprocess: a dedicated capture loop
//! thread owns the `PipeWire` loop and a capture `Stream` connected with
//! `RT_PROCESS`, so `process` runs on `PipeWire`'s realtime data thread. There
//! it only copies or downmixes samples into a preallocated lock-free ring and
//! latches losses in atomics (`DataPath`). The loop thread drains that ring
//! into [`Producer::push`] and owns everything else: chunking, stats, health,
//! the phase deadlines and teardown.
//!
//! Replaces the `pw-record` subprocess backend (feature
//! 002-native-pipewire-backend, FR-016). Adds what the subprocess couldn't do
//! in-process: node selection by stable `node.name` (T021), channel
//! pick/downmix on multi-channel interfaces (T025), and graph-side
//! resample/downmix to the negotiated format. Real
//! DSP stays in the `PipeWire` graph upstream of our node (§10) — this backend
//! only selects, converts, observes.
//!
//! The module is named `native` (not `pipewire`) to avoid colliding with the
//! `pipewire` crate.

mod continuity;
mod datapath;
mod session;
pub(crate) use session::connect_core;
mod stream;
mod supervisor;
#[cfg(test)]
mod tests;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use myna_core::CaptureError;

use crate::backend::{CaptureBackend, CaptureSpec, Producer};

pub(crate) use datapath::channel_positions;

thread_local! {
    /// Set on the capture loop thread, which `process` must never run on.
    static ON_CAPTURE_LOOP: Cell<bool> = const { Cell::new(false) };
}

/// Native `PipeWire` capture backend. Construct with [`PipeWireBackend::new`];
/// use through `CaptureSource::builder(fmt).backend(Box::new(...))`.
#[derive(Debug, Default)]
pub struct PipeWireBackend {
    /// Daemon remote to connect to (`remote.name`, may be an absolute socket
    /// path). `None` = the session default. Advanced/testing seam — e.g. the
    /// gated suite's private no-session-manager daemon.
    remote: Option<String>,
}

impl PipeWireBackend {
    pub fn new() -> Self {
        Self::default()
    }

    /// Connect to a specific daemon remote instead of the session default.
    pub fn with_remote(remote: impl Into<String>) -> Self {
        Self {
            remote: Some(remote.into()),
        }
    }
}

impl CaptureBackend for PipeWireBackend {
    fn start(self: Box<Self>, spec: CaptureSpec, producer: Producer) {
        // Only S16LE lives in the format universe today. Reject other widths
        // up front — cheap, testable offline
        // (T008), no PipeWire connection needed.
        if spec.format.sample_width_bytes != 2 {
            producer.finish(Some(CaptureError::UnsupportedFormat(spec.format)));
            return;
        }
        // Validate channel-index selection up front (T026): indices must be
        // non-empty and downmix to the negotiated channel count. The actual
        // pick/downmix happens graph-side + in the process callback (T025).
        if spec.channels.as_ref().is_some_and(Vec::is_empty) {
            producer.finish(Some(CaptureError::Backend(
                "channel selection is empty; give at least one channel index".into(),
            )));
            return;
        }
        // The loop and its objects are not `Send`, so everything PipeWire
        // lives on this thread. A failed spawn drops the producer, which
        // faults the capture rather than hanging it.
        let remote = self.remote;
        drop(
            std::thread::Builder::new()
                .name("myna-pw-capture".into())
                .spawn(move || run_capture(spec, producer, remote)),
        );
    }
}

/// The capture thread body. Every `PipeWire` object lives inside
/// [`session::capture_session`] and is released when it returns; only then
/// does the producer deliver the one terminal outcome, so the producer's
/// release (the end of the health stream) means `PipeWire` is released too.
#[expect(
    clippy::needless_pass_by_value,
    reason = "thread entry point takes ownership of moved capture state"
)]
fn run_capture(spec: CaptureSpec, producer: Producer, remote: Option<String>) {
    ON_CAPTURE_LOOP.with(|on| on.set(true));
    let producer = Rc::new(RefCell::new(Some(producer)));
    let fault = session::capture_session(&spec, &producer, remote.as_deref());
    let producer = producer.borrow_mut().take();
    if let Some(p) = producer {
        p.finish(fault);
    }
}
