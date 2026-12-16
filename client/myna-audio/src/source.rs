//! [`CaptureSource`] — the adapter itself: one public
//! type implementing `AudioSource` over any [`CaptureBackend`], composing the
//! re-chunker, the stats tap, and the bounded pre-ready ring.
//!
//! `capture()` is the hotkey press: the backend starts and the ring fills the
//! moment it is called. The consumer may defer polling (the accept-gate);
//! nothing is lost up to the ring depth *while the model loads*, and once the
//! consumer starts draining (server `ready`) nothing is dropped at all — the
//! buffer grows to absorb lag rather than discard captured speech (see
//! [`crate::ring`]). `stop()` on the handle drains then ends; dropping the
//! stream aborts and discards (§3/§6).

use std::sync::Arc;
use std::time::Duration;

use myna_core::{
    AudioFormat, AudioSource, CaptureHealth, CaptureHealthStream, CaptureStream, StopHandle,
};
use tokio::sync::watch;

use crate::backend::{CaptureBackend, CaptureRole, CaptureSpec, Producer, Target, TargetKind};
use crate::ring::Ring;
use crate::stats::AudioStats;

/// Default capture-buffer bound (§6) — the **overload guard**. The buffer never
/// silently drops; it grows to hold audio across the cold-load window and any
/// transient service lag. This bound only exists so a service that is
/// *persistently* slower than realtime faults
/// ([`myna_core::CaptureError::Overloaded`]) instead of growing without limit.
/// It is deliberately generous — 5 minutes (~9.6 MB at 16 kHz mono S16LE) — so
/// normal dictation, including a slow cold load, never trips it. **Provisional**
/// — revisit alongside T29.
pub(crate) const DEFAULT_RING_DEPTH: Duration = Duration::from_secs(300);

/// Default chunk duration (~100 ms, the prototype's value): small enough for
/// low latency, large enough to avoid per-chunk overhead.
pub(crate) const DEFAULT_CHUNK: Duration = Duration::from_millis(100);

/// The audio adapter: capture from a backend into a bounded ring, exactly one
/// format, with a stats tap. Construct via [`CaptureSource::builder`].
pub struct CaptureSource {
    format: AudioFormat,
    ring_depth: Duration,
    chunk: Duration,
    target: Option<String>,
    kind: TargetKind,
    role: CaptureRole,
    channels: Option<Vec<u8>>,
    backend: Box<dyn CaptureBackend>,
    stop: StopHandle,
    stats: watch::Sender<AudioStats>,
    health: watch::Sender<CaptureHealth>,
    health_rx: watch::Receiver<CaptureHealth>,
}

impl std::fmt::Debug for CaptureSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CaptureSource").finish_non_exhaustive()
    }
}

impl CaptureSource {
    /// Start building a source that produces exactly `format` — set by the
    /// dictation service from the STT service's advertised capabilities (§7);
    /// the adapter never chooses it.
    pub fn builder(format: AudioFormat) -> CaptureSourceBuilder {
        CaptureSourceBuilder {
            format,
            ring_depth: DEFAULT_RING_DEPTH,
            chunk: DEFAULT_CHUNK,
            target: None,
            kind: TargetKind::Name,
            role: CaptureRole::Dictation,
            channels: None,
            backend: (),
        }
    }

    /// The stats tap (§8): latest capture health, conflating by design (a
    /// level meter wants the latest value, not history). Holding a `borrow()`
    /// stalls the thread that publishes it; past the native backend's 2 s
    /// realtime buffer that faults capture, so never hold one across a wait.
    pub fn stats(&self) -> watch::Receiver<AudioStats> {
        self.stats.subscribe()
    }

    /// Graceful stop (hotkey release): drain everything captured, then end.
    pub fn stop_handle(&self) -> StopHandle {
        self.stop.clone()
    }
}

impl AudioSource for CaptureSource {
    fn format(&self) -> AudioFormat {
        self.format
    }

    fn health(&self) -> CaptureHealthStream {
        let rx = self.health_rx.clone();
        Box::pin(futures_util::stream::unfold(
            (rx, true),
            |(mut rx, first)| async move {
                if !first && rx.changed().await.is_err() {
                    return None;
                }
                let health = rx.borrow_and_update().clone();
                Some((health, (rx, false)))
            },
        ))
    }

    fn capture(self: Box<Self>) -> CaptureStream {
        let frame_bytes = (usize::from(self.format.channels)
            * usize::from(self.format.sample_width_bytes))
        .max(1);
        let bps = f64::from(self.format.bytes_per_second().max(1));
        #[expect(
            clippy::as_conversions,
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "chunk duration in seconds to PCM byte length"
        )]
        let mut chunk_bytes = (bps * self.chunk.as_secs_f64()) as usize;
        chunk_bytes -= chunk_bytes % frame_bytes;
        chunk_bytes = chunk_bytes.max(frame_bytes);
        // The buffer never silently drops; `ring_depth` is now the *overload
        // bound* — generous enough that normal dictation (incl. a slow cold
        // load) never trips it, but finite so a service that can't keep up
        // faults instead of growing without bound (see `crate::ring`).
        #[expect(
            clippy::as_conversions,
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "ring depth in seconds to PCM byte capacity"
        )]
        let max_bytes = ((bps * self.ring_depth.as_secs_f64()) as usize).max(chunk_bytes);

        let ring = Ring::new(max_bytes, self.format);
        let producer = Producer::new(
            Arc::clone(&ring),
            self.stats.clone(),
            self.health,
            self.format,
            chunk_bytes,
            frame_bytes,
        );
        let spec = CaptureSpec {
            format: self.format,
            target: self.target,
            kind: self.kind,
            role: self.role,
            channels: self.channels,
            stop: self.stop.clone(),
        };

        // Opening happens behind the stream: a failure to open is its one
        // Err, then None, never an empty stream masquerading as a clean end.
        self.backend.start(spec, producer);

        // The guard rides inside the stream: dropping the stream (abort) trips
        // the stop flag for the backend and discards the ring.
        let guard = ConsumerGuard {
            ring,
            stop: self.stop,
        };
        Box::pin(futures_util::stream::unfold(guard, |guard| async move {
            guard.ring.next().await.map(|item| (item, guard))
        }))
    }
}

struct ConsumerGuard {
    ring: Arc<Ring>,
    stop: StopHandle,
}

impl Drop for ConsumerGuard {
    fn drop(&mut self) {
        self.stop.stop();
        self.ring.close();
    }
}

/// Builder for [`CaptureSource`]. A backend is required; everything else has
/// the documented defaults.
pub struct CaptureSourceBuilder<B = ()> {
    format: AudioFormat,
    ring_depth: Duration,
    chunk: Duration,
    target: Option<String>,
    kind: TargetKind,
    role: CaptureRole,
    channels: Option<Vec<u8>>,
    backend: B,
}

impl<B> std::fmt::Debug for CaptureSourceBuilder<B> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CaptureSourceBuilder")
            .finish_non_exhaustive()
    }
}

impl<B> CaptureSourceBuilder<B> {
    /// Capture-buffer overload bound (§6). The buffer never silently drops; this
    /// is the finite limit past which a service that can't keep up faults
    /// ([`myna_core::CaptureError::Overloaded`]) rather than growing without
    /// bound. Keep it generous (see [`DEFAULT_RING_DEPTH`]).
    #[must_use]
    pub fn ring_depth(mut self, depth: Duration) -> Self {
        self.ring_depth = depth;
        self
    }

    /// Chunk duration (whole frames; default ~100 ms).
    #[must_use]
    pub fn chunk(mut self, chunk: Duration) -> Self {
        self.chunk = chunk;
        self
    }

    /// Capture from this `PipeWire` node (stable `node.name`, §9).
    #[must_use]
    pub fn target(mut self, node: impl Into<String>) -> Self {
        self.target = Some(node.into());
        self.kind = TargetKind::Name;
        self
    }

    /// Capture from this node, named as its kind says: a microphone, an
    /// application's stream.
    #[must_use]
    pub fn capture_target(mut self, target: Target) -> Self {
        self.target = Some(target.value);
        self.kind = target.kind;
        self
    }

    /// What the stream announces itself as (default: dictation's).
    #[must_use]
    pub fn role(mut self, role: CaptureRole) -> Self {
        self.role = role;
        self
    }

    /// Pick/downmix these channel indices on a multi-channel device (§9).
    #[must_use]
    pub fn channels(mut self, indices: Vec<u8>) -> Self {
        self.channels = Some(indices);
        self
    }

    /// The capture backend (§5) — required.
    #[must_use]
    pub fn backend(
        self,
        backend: Box<dyn CaptureBackend>,
    ) -> CaptureSourceBuilder<Box<dyn CaptureBackend>> {
        CaptureSourceBuilder {
            format: self.format,
            ring_depth: self.ring_depth,
            chunk: self.chunk,
            target: self.target,
            kind: self.kind,
            role: self.role,
            channels: self.channels,
            backend,
        }
    }
}

impl CaptureSourceBuilder<Box<dyn CaptureBackend>> {
    pub fn build(self) -> CaptureSource {
        let (stats, _) = watch::channel(AudioStats::default());
        let (health, health_rx) = watch::channel(CaptureHealth::Opening);
        CaptureSource {
            format: self.format,
            ring_depth: self.ring_depth,
            chunk: self.chunk,
            target: self.target,
            kind: self.kind,
            role: self.role,
            channels: self.channels,
            backend: self.backend,
            stop: StopHandle::default(),
            stats,
            health,
            health_rx,
        }
    }
}

#[cfg(test)]
mod debug_tests {
    use super::*;
    use crate::fake::ScriptedBackend;

    #[test]
    fn builder_and_source_implement_debug() {
        let builder = CaptureSource::builder(AudioFormat::default())
            .backend(Box::new(ScriptedBackend::new(Vec::new())));
        assert!(format!("{builder:?}").contains("CaptureSourceBuilder"));
        let source = builder.build();
        assert!(format!("{source:?}").contains("CaptureSource"));
    }
}
