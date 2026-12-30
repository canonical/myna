//! Keeps Myna's own start cue out of what the model hears.
//!
//! The microphone picks the chime up from the speakers, and a model that is
//! handed it tags the span as music or speaks the chime. [`Quiet`] is open
//! from the moment the start cue is queued until the player has finished it
//! and the room has had [`TAIL`] to carry it to the microphone; the chunks
//! captured meanwhile are replaced by silence of the same length, so the
//! timeline the backend sees is unchanged.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use futures_util::StreamExt;
use myna_core::{AudioFormat, AudioSource, CaptureHealthStream, CaptureStream};
use tokio::time::Instant;

/// How long after the player finishes the cue the microphone can still hear
/// it: output buffering, the air and the room's decay.
pub const TAIL: Duration = Duration::from_millis(200);

/// The longest the gate stays open on the player's say-so, so a stuck
/// output cannot silence a whole dictation.
const LONGEST: Duration = Duration::from_millis(2000);

#[derive(Clone, Copy, Debug, Default)]
enum Spell {
    #[default]
    Off,
    Sounding(Instant),
    Fading(Instant),
}

#[derive(Debug, Clone, Default)]
pub struct Quiet(Arc<Mutex<Spell>>);

impl Quiet {
    fn spell(&self) -> std::sync::MutexGuard<'_, Spell> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The start cue is about to play. The mark names this cue for
    /// [`Quiet::release`].
    pub fn begin(&self) -> Instant {
        let now = Instant::now();
        *self.spell() = Spell::Sounding(now);
        now
    }

    /// The cue `mark` named cannot reach the microphone (it plays in the ear):
    /// stop silencing it. A later cue is not touched.
    pub fn release(&self, mark: Instant) {
        let mut spell = self.spell();
        if matches!(*spell, Spell::Sounding(since) if since == mark) {
            *spell = Spell::Off;
        }
    }

    /// The player is done with the cue (played, or failed): the microphone
    /// may hear it for `tail` more.
    pub fn end(&self, tail: Duration) {
        let mut spell = self.spell();
        if matches!(*spell, Spell::Sounding(_)) {
            *spell = Spell::Fading(Instant::now() + tail);
        }
    }

    /// Whether what the microphone hears now may be the cue.
    pub fn muted(&self) -> bool {
        match *self.spell() {
            Spell::Off => false,
            Spell::Sounding(since) => since.elapsed() < LONGEST,
            Spell::Fading(until) => Instant::now() < until,
        }
    }

    /// `source`, with the chunks heard while the cue sounds made silent.
    pub fn mute<S: AudioSource>(&self, source: S) -> Muted<S> {
        Muted {
            inner: source,
            quiet: self.clone(),
        }
    }
}

#[derive(Debug)]
pub struct Muted<S> {
    inner: S,
    quiet: Quiet,
}

impl<S: AudioSource> AudioSource for Muted<S> {
    fn format(&self) -> AudioFormat {
        self.inner.format()
    }

    fn health(&self) -> CaptureHealthStream {
        self.inner.health()
    }

    fn capture(self: Box<Self>) -> CaptureStream {
        let Muted { inner, quiet } = *self;
        Box::new(inner)
            .capture()
            .map(move |item| {
                item.map(|mut chunk| {
                    if quiet.muted() {
                        chunk.data = vec![0; chunk.data.len()].into();
                    }
                    chunk
                })
            })
            .boxed()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use myna_audio::{CaptureSource, ScriptedBackend, Step};
    use myna_orchestrator::{CollectingSink, FakeBackend, run_dictation};

    use super::*;

    const CUE: u8 = 0x11;
    const SPEECH: u8 = 0x22;

    fn loud(byte: u8, ms: usize) -> Vec<u8> {
        vec![byte; 32 * ms]
    }

    async fn sent(quiet: &Quiet, steps: Vec<Step>) -> Vec<u8> {
        let source = CaptureSource::builder(AudioFormat::default())
            .backend(Box::new(ScriptedBackend::new(steps)))
            .build();
        let heard = Arc::new(Mutex::new(Vec::new()));
        let backend = FakeBackend::commit_drain().hearing(Arc::clone(&heard));
        let mut sink = CollectingSink::default();
        run_dictation(
            &backend,
            myna_core::SessionConfig::default(),
            quiet.mute(source),
            &mut sink,
        )
        .await
        .expect("the session ends");
        heard.lock().unwrap().clone()
    }

    /// What the daemon sends up while its start cue plays: the chime and its
    /// ring, a cue-length lead-in, never reach the backend, and the speech
    /// after them does, whole.
    #[tokio::test(start_paused = true)]
    async fn a_cue_in_the_ear_stops_being_silenced_but_a_later_cue_is_not_released() {
        let quiet = Quiet::default();
        let first = quiet.begin();
        assert!(quiet.muted());
        quiet.release(first);
        assert!(!quiet.muted());
        tokio::time::advance(Duration::from_millis(10)).await;
        let second = quiet.begin();
        quiet.release(first);
        assert!(quiet.muted());
        quiet.release(second);
        assert!(!quiet.muted());
    }

    #[tokio::test(start_paused = true)]
    async fn a_cue_length_lead_in_is_not_sent_to_the_backend() {
        let quiet = Quiet::default();
        quiet.begin();
        tokio::spawn({
            let quiet = quiet.clone();
            async move {
                tokio::time::sleep(Duration::from_millis(250)).await;
                quiet.end(Duration::from_millis(100));
            }
        });
        let sent = sent(
            &quiet,
            vec![
                Step::Bytes(loud(CUE, 100)),
                Step::Wait(Duration::from_millis(300)),
                Step::Bytes(loud(CUE, 100)),
                Step::Wait(Duration::from_millis(100)),
                Step::Bytes(loud(SPEECH, 100)),
            ],
        )
        .await;
        assert!(!sent.contains(&CUE), "the cue reached the backend");
        assert_eq!(sent.len(), 32 * 300, "the timeline keeps its length");
        assert!(sent[..32 * 200].iter().all(|b| *b == 0));
        assert!(
            sent[32 * 200..] == loud(SPEECH, 100),
            "the speech arrives whole"
        );
    }

    /// A press whose cue never played hears nothing muted.
    #[tokio::test(start_paused = true)]
    async fn without_a_cue_the_first_word_is_sent_whole() {
        let sent = sent(&Quiet::default(), vec![Step::Bytes(loud(SPEECH, 100))]).await;
        assert!(sent == loud(SPEECH, 100), "the first word arrives whole");
    }

    /// A player that hangs on its output does not silence the dictation.
    #[tokio::test(start_paused = true)]
    async fn a_cue_that_never_ends_stops_muting_after_a_moment() {
        let quiet = Quiet::default();
        quiet.begin();
        assert!(quiet.muted());
        tokio::time::sleep(LONGEST + Duration::from_millis(1)).await;
        assert!(!quiet.muted());
    }

    /// Replays a recorded press through the same path the daemon runs:
    /// `MYNA_REPLAY_IN` is s16le 16 kHz mono PCM whose start cue plays
    /// from `MYNA_REPLAY_CUE_START_MS` for `MYNA_REPLAY_CUE_MS`; what the
    /// backend is sent goes to `MYNA_REPLAY_OUT`. Run by hand (`--ignored`),
    /// to feed a model the sweep of cues and gaps.
    #[tokio::test(start_paused = true)]
    #[ignore = "driven by dev tooling through MYNA_REPLAY_* variables"]
    async fn replay_a_recorded_press() {
        let var = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("{name} unset"));
        let ms = |name: &str| Duration::from_millis(var(name).parse().expect("milliseconds"));
        let pcm = std::fs::read(var("MYNA_REPLAY_IN")).expect("input PCM");
        let (start, len) = (ms("MYNA_REPLAY_CUE_START_MS"), ms("MYNA_REPLAY_CUE_MS"));
        let quiet = Quiet::default();
        quiet.begin();
        tokio::spawn({
            let quiet = quiet.clone();
            async move {
                tokio::time::sleep(start + len).await;
                quiet.end(TAIL);
            }
        });
        let steps = pcm
            .chunks(32 * 20)
            .flat_map(|chunk| {
                [
                    Step::Bytes(chunk.to_vec()),
                    Step::Wait(Duration::from_millis(20)),
                ]
            })
            .collect();
        std::fs::write(var("MYNA_REPLAY_OUT"), sent(&quiet, steps).await).expect("output PCM");
    }
}
