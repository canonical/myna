//! `FakeBackend` — the T40 in-process backend fixture, and a **permanent
//! regression asset** (the Rust mirror of the Python `FakeAdapter`).
//!
//! It implements [`BackendClient`] without a model, a socket, or audio
//! inspection: `open_session` spawns a task that plays a scripted sequence of
//! transcript events into the downstream channel while draining (and ignoring)
//! the audio the FSM pushes up. That lets the orchestrator FSM and its driver be
//! exercised end-to-end — including the full `STATUS` liveness sequence
//! (`loading → ready → transcribing`) and async edge cases — with zero I/O and deterministic
//! output.
//!
//! Unlike the ws wire (where the pump treats any `transcription.error` as
//! terminal and closes), the fixture emits exactly the script it is given and
//! nothing more, so advisory/recoverable-error and commit-drain scenarios can be
//! staged precisely.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use tokio::sync::Notify;

use myna_core::{
    ErrorData, PHASE_PREPARING, PHASE_READY, PHASE_TRANSCRIBING, PROTOCOL_VERSION, Progress,
    SessionConfig, TranscriptionEvent, TranscriptionFinal,
};

use super::{BackendClient, BackendError, BackendHandle, EventSender, Outbound, Outbox, channels};
use crate::task::TaskGuard;

const EVENT_CAPACITY: usize = 64;
const OUTBOUND_CAPACITY: usize = 16;

/// A step in a fake session script.
#[derive(Clone, Debug)]
pub enum FakeStep {
    /// Emit an event downstream immediately.
    Emit(TranscriptionEvent),
    /// Block until the FSM sends `session.finish` (or aborts). Models a backend
    /// that only decodes the tail after end-of-audio — the §3C commit-drain
    /// subtlety.
    WaitForFinish,
}

/// A scripted, model-free [`BackendClient`].
#[derive(Debug)]
pub struct FakeBackend {
    script: Vec<FakeStep>,
    heard: Option<Arc<std::sync::Mutex<Vec<u8>>>>,
}

impl FakeBackend {
    /// Build from an explicit script.
    pub fn new(script: Vec<FakeStep>) -> Self {
        Self {
            script,
            heard: None,
        }
    }

    /// Keep every byte of PCM the session sends up, in order.
    #[must_use]
    pub fn hearing(mut self, heard: Arc<std::sync::Mutex<Vec<u8>>>) -> Self {
        self.heard = Some(heard);
        self
    }

    /// The canonical happy path: the full `STATUS` liveness sequence, a UI
    /// snippet, two committed segments, and a terminal `done` — mirroring the
    /// Python fake adapter's `default_script` plus loading→ready liveness.
    pub fn happy_path() -> Self {
        Self::new(vec![
            FakeStep::Emit(loading()),
            FakeStep::Emit(ready()),
            FakeStep::Emit(transcribing()),
            FakeStep::Emit(snippet("The quick")),
            FakeStep::Emit(final_seg("The quick brown fox")),
            FakeStep::Emit(snippet("jumps over")),
            FakeStep::Emit(final_seg("jumps over the lazy dog.")),
            FakeStep::Emit(done("The quick brown fox jumps over the lazy dog.")),
        ])
    }

    /// §3C commit-drain: the model is ready and emits an early segment, but the
    /// tail final and `done` only come *after* `session.finish`.
    pub fn commit_drain() -> Self {
        Self::new(vec![
            FakeStep::Emit(loading()),
            FakeStep::Emit(ready()),
            FakeStep::Emit(final_seg("the quick brown fox")),
            FakeStep::WaitForFinish,
            FakeStep::Emit(final_seg("jumps over the lazy dog.")),
            FakeStep::Emit(done("the quick brown fox jumps over the lazy dog.")),
        ])
    }

    /// §3B error mid-stream: some progress, then a terminal error instead of a
    /// `done`.
    pub fn mid_stream_error(code: &str, message: &str) -> Self {
        Self::new(vec![
            FakeStep::Emit(loading()),
            FakeStep::Emit(ready()),
            FakeStep::Emit(final_seg("the quick")),
            FakeStep::Emit(error(code, message)),
        ])
    }
}

#[async_trait::async_trait]
impl BackendClient for FakeBackend {
    async fn open_session(&self, _config: SessionConfig) -> Result<BackendHandle, BackendError> {
        let (sink, outbox, events, ev_tx) = channels(OUTBOUND_CAPACITY, EVENT_CAPACITY);
        let task = TaskGuard::spawn(pump(self.script.clone(), self.heard.clone(), outbox, ev_tx));
        Ok(BackendHandle::new(
            sink,
            events.owning(task),
            Some(PROTOCOL_VERSION.to_string()),
        ))
    }
}

/// Drives one fake session: a background drain reads outbound audio/control
/// (signalling on `session.finish`/abort), while the foreground plays the
/// script into the event channel.
async fn pump(
    script: Vec<FakeStep>,
    heard: Option<Arc<std::sync::Mutex<Vec<u8>>>>,
    mut outbox: Outbox,
    ev_tx: EventSender,
) {
    let finished = Arc::new(Notify::new());
    let aborted = Arc::new(AtomicBool::new(false));

    let drain_finished = Arc::clone(&finished);
    let drain_aborted = Arc::clone(&aborted);
    let drain = TaskGuard::spawn(async move {
        loop {
            tokio::select! {
                biased;
                () = outbox.abort.aborted() => {
                    drain_aborted.store(true, Ordering::SeqCst);
                    break;
                }
                outbound = outbox.queue.recv() => match outbound {
                    Some(Outbound::Audio(chunk)) => {
                        if let Some(heard) = &heard {
                            heard
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner)
                                .extend_from_slice(&chunk.data);
                        }
                    }
                    // `notify_one` stores a permit, so a `notified()` that runs
                    // *later* still wakes — no lost-wakeup race with WaitForFinish.
                    Some(Outbound::Finish) => drain_finished.notify_one(),
                    None => break,
                },
            }
        }
        // Aborted, or the sink dropped (FSM done) — release any pending
        // WaitForFinish.
        drain_finished.notify_one();
    });

    for step in script {
        if aborted.load(Ordering::SeqCst) {
            break;
        }
        match step {
            FakeStep::Emit(event) => {
                if ev_tx.send(Ok(event)).await.is_err() {
                    break; // FSM dropped the receiver (terminal reached / abort)
                }
            }
            FakeStep::WaitForFinish => {
                finished.notified().await;
                if aborted.load(Ordering::SeqCst) {
                    break;
                }
            }
        }
    }

    // Dropping `ev_tx` closes the event stream; if the script didn't end in a
    // terminal event, the driver observes the close and fails the session.
    drop(ev_tx);
    drain.cancel().await;
}

// --- event constructors (kept here so the scripts read declaratively) --------

fn loading() -> TranscriptionEvent {
    TranscriptionEvent::Progress(Progress::phase(PHASE_PREPARING))
}

fn ready() -> TranscriptionEvent {
    TranscriptionEvent::Progress(Progress::phase(PHASE_READY))
}

fn transcribing() -> TranscriptionEvent {
    TranscriptionEvent::Progress(Progress::phase(PHASE_TRANSCRIBING))
}

fn snippet(text: &str) -> TranscriptionEvent {
    TranscriptionEvent::Progress(Progress::snippet(PHASE_TRANSCRIBING, text))
}

fn final_seg(text: &str) -> TranscriptionEvent {
    TranscriptionEvent::Final(TranscriptionFinal {
        text: text.into(),
        segments: vec![],
        ..Default::default()
    })
}

fn done(text: &str) -> TranscriptionEvent {
    TranscriptionEvent::Done(TranscriptionFinal {
        text: text.into(),
        segments: vec![],
        ..Default::default()
    })
}

fn error(code: &str, message: &str) -> TranscriptionEvent {
    TranscriptionEvent::Error(ErrorData {
        code: code.into(),
        message: message.into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::WavFileSource;
    use crate::fsm::SessionOutcome;
    use crate::runner::run_dictation;
    use crate::sink::CollectingSink;
    use myna_core::{AudioFormat, SessionConfig};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    /// Minimal in-memory canonical PCM WAV of `seconds` of silence.
    fn silence_wav(seconds: f64) -> std::path::PathBuf {
        // Tests share this process; a clock reading is not a unique name.
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let fmt = AudioFormat::default();
        #[expect(
            clippy::as_conversions,
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "test silence duration to byte count"
        )]
        let len = (f64::from(fmt.bytes_per_second()) * seconds) as usize;
        let data = vec![0u8; len];
        let data_len = u32::try_from(data.len()).unwrap();
        let block_align = u16::from(fmt.channels) * u16::from(fmt.sample_width_bytes);
        let mut out = Vec::new();
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36 + data_len).to_le_bytes());
        out.extend_from_slice(b"WAVEfmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&u16::from(fmt.channels).to_le_bytes());
        out.extend_from_slice(&fmt.sample_rate_hz.to_le_bytes());
        out.extend_from_slice(&fmt.bytes_per_second().to_le_bytes());
        out.extend_from_slice(&block_align.to_le_bytes());
        out.extend_from_slice(&(u16::from(fmt.sample_width_bytes) * 8).to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&data_len.to_le_bytes());
        out.extend_from_slice(&data);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("myna-gate-{}-{n}.wav", std::process::id()));
        std::fs::write(&path, out).unwrap();
        path
    }

    /// A backend that records whether any audio arrived *before* it emitted
    /// `ready`, then finishes cleanly. It delays `ready` behind a short sleep,
    /// so a client that streamed eagerly would push audio into the closed gate
    /// during the window.
    struct GateProbe {
        audio_before_ready: Arc<AtomicBool>,
    }

    #[async_trait::async_trait]
    impl BackendClient for GateProbe {
        async fn open_session(
            &self,
            _config: SessionConfig,
        ) -> Result<BackendHandle, BackendError> {
            let (sink, mut outbox, events, ev_tx) = channels(OUTBOUND_CAPACITY, EVENT_CAPACITY);
            let flag = Arc::clone(&self.audio_before_ready);
            tokio::spawn(async move {
                let ready_emitted = Arc::new(AtomicBool::new(false));
                let drain_ready = Arc::clone(&ready_emitted);
                let drain = tokio::spawn(async move {
                    while let Some(o) = outbox.queue.recv().await {
                        match o {
                            Outbound::Audio(_) => {
                                if !drain_ready.load(Ordering::SeqCst) {
                                    flag.store(true, Ordering::SeqCst);
                                }
                            }
                            Outbound::Finish => break,
                        }
                    }
                });
                drop(ev_tx.send(Ok(loading())).await);
                // A window in which an ungated client would leak audio early.
                tokio::time::sleep(Duration::from_millis(50)).await;
                ready_emitted.store(true, Ordering::SeqCst);
                drop(ev_tx.send(Ok(ready())).await);
                drop(drain.await); // audio streamed + finished
                drop(ev_tx.send(Ok(final_seg("ok"))).await);
                drop(ev_tx.send(Ok(done("ok"))).await);
            });
            Ok(BackendHandle::new(
                sink,
                events,
                Some(PROTOCOL_VERSION.to_string()),
            ))
        }
    }

    /// Regression for the deadlock/mass-drop this fixture family exists to guard:
    /// the runner's client-side accept-gate must hold every chunk until the
    /// backend signals `ready`. Without the gate (audio streamed eagerly), the
    /// probe would see audio during its pre-ready window and the assert trips.
    #[tokio::test]
    async fn runner_gates_all_audio_until_ready() {
        let path = silence_wav(0.5);
        let source = WavFileSource::new(&path).unwrap().with_chunk_seconds(0.05);
        let audio_before_ready = Arc::new(AtomicBool::new(false));
        let backend = GateProbe {
            audio_before_ready: Arc::clone(&audio_before_ready),
        };
        let mut sink = CollectingSink::default();

        let outcome = run_dictation(&backend, SessionConfig::default(), source, &mut sink)
            .await
            .unwrap();

        assert!(
            !audio_before_ready.load(Ordering::SeqCst),
            "audio reached the backend before `ready` — the accept-gate leaked"
        );
        assert_eq!(
            outcome,
            SessionOutcome::Completed {
                transcript: "ok".into()
            }
        );
        drop(std::fs::remove_file(&path));
    }

    /// A backend that delays `ready` (model still loading) and counts every
    /// audio byte the FSM forwards after the gate opens.
    struct CountingLateReady {
        received: Arc<std::sync::atomic::AtomicUsize>,
    }

    #[async_trait::async_trait]
    impl BackendClient for CountingLateReady {
        async fn open_session(
            &self,
            _config: SessionConfig,
        ) -> Result<BackendHandle, BackendError> {
            use std::sync::atomic::Ordering;
            let (sink, mut outbox, events, ev_tx) = channels(OUTBOUND_CAPACITY, EVENT_CAPACITY);
            let received = Arc::clone(&self.received);
            tokio::spawn(async move {
                drop(ev_tx.send(Ok(loading())).await);
                // The model "loads" for a beat while the client keeps capturing.
                tokio::time::sleep(Duration::from_millis(200)).await;
                drop(ev_tx.send(Ok(ready())).await);
                while let Some(o) = outbox.queue.recv().await {
                    match o {
                        Outbound::Audio(chunk) => {
                            received.fetch_add(chunk.data.len(), Ordering::SeqCst);
                        }
                        Outbound::Finish => break,
                    }
                }
                drop(ev_tx.send(Ok(final_seg("ok"))).await);
                drop(ev_tx.send(Ok(done("ok"))).await);
            });
            Ok(BackendHandle::new(
                sink,
                events,
                Some(PROTOCOL_VERSION.to_string()),
            ))
        }
    }

    /// Reproduction of the desktop "only the last few seconds land" bug: a live
    /// mic fills the capture ring while the server model loads (`ready` lags).
    /// Every captured byte must survive to reach the backend once the gate
    /// opens — the ring is a hold-during-load buffer, not a lossy rolling
    /// window (§6, and the explicit product requirement).
    #[tokio::test]
    async fn no_audio_is_dropped_when_ready_lags_capture() {
        use myna_audio::{CaptureSource, ScriptedBackend, Step};
        use std::sync::atomic::{AtomicUsize, Ordering};

        let fmt = AudioFormat::default();
        // ~1 s of audio (10 × 0.1 s), paced like a live mic. The default buffer
        // bound is generous, so nothing is dropped while `ready` lags.
        let bytes_per_chunk = usize::try_from(fmt.bytes_per_second()).unwrap() / 10; // 0.1 s
        let total_bytes = bytes_per_chunk * 10;
        let mut steps = Vec::new();
        for _ in 0..10 {
            steps.push(Step::Bytes(vec![7u8; bytes_per_chunk]));
            steps.push(Step::Wait(Duration::from_millis(20)));
        }
        let source = CaptureSource::builder(fmt)
            .backend(Box::new(ScriptedBackend::new(steps)))
            .build();

        let received = Arc::new(AtomicUsize::new(0));
        let backend = CountingLateReady {
            received: Arc::clone(&received),
        };
        let mut sink = CollectingSink::default();

        let outcome = run_dictation(&backend, SessionConfig::default(), source, &mut sink)
            .await
            .unwrap();

        assert!(matches!(outcome, SessionOutcome::Completed { .. }));
        assert_eq!(
            received.load(Ordering::SeqCst),
            total_bytes,
            "every captured byte must reach the backend — the ring must not drop \
             audio captured while the model was loading"
        );
    }
}
