//! What the microphone heard during one press, kept for the record of past
//! dictations: filled only while that record is kept, read once when the
//! dictation is recorded, and never written anywhere else.

use std::sync::{Arc, Mutex, PoisonError};

use futures_util::StreamExt;
use myna_core::{AudioFormat, AudioSource, CaptureHealthStream, CaptureStream};

/// The longest stretch kept: past it the rest of the press is not recorded.
pub const MAX_SECONDS: u32 = 30 * 60;

#[derive(Default)]
struct Reel {
    format: Option<AudioFormat>,
    pcm: Vec<u8>,
}

/// The press's audio, shared by the session that fills it and the pipeline
/// that records it. Each press starts it afresh or leaves it empty.
#[derive(Clone, Default)]
pub struct Tape(Arc<Mutex<Reel>>);

impl std::fmt::Debug for Tape {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Tape").finish_non_exhaustive()
    }
}

impl Tape {
    fn reel(&self) -> std::sync::MutexGuard<'_, Reel> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Forget what the last press left: this one records nothing.
    pub fn clear(&self) {
        *self.reel() = Reel::default();
    }

    /// Record what `source` captures, from empty.
    pub fn record<S: AudioSource>(&self, source: S) -> Taped<S> {
        *self.reel() = Reel {
            format: Some(source.format()),
            pcm: Vec::new(),
        };
        Taped {
            inner: source,
            tape: self.clone(),
        }
    }

    /// What was recorded since the press, leaving the tape empty.
    pub fn take(&self) -> Option<(AudioFormat, Vec<u8>)> {
        let reel = std::mem::take(&mut *self.reel());
        let format = reel.format?;
        (!reel.pcm.is_empty()).then_some((format, reel.pcm))
    }

    /// A tape that recorded `pcm` in `format`.
    #[cfg(test)]
    pub(crate) fn filled(format: AudioFormat, pcm: &[u8]) -> Self {
        let tape = Self::default();
        tape.reel().format = Some(format);
        tape.add(pcm);
        tape
    }

    fn add(&self, data: &[u8]) {
        let mut reel = self.reel();
        let Some(format) = reel.format else {
            return;
        };
        let cap = (format.bytes_per_second() as usize).saturating_mul(MAX_SECONDS as usize);
        // Chunks and the cap are whole frames, so the cut is on a frame too.
        let room = cap.saturating_sub(reel.pcm.len());
        reel.pcm
            .extend_from_slice(data.get(..data.len().min(room)).unwrap_or_default());
    }
}

/// An [`AudioSource`] whose audio also goes onto a [`Tape`].
#[derive(Debug)]
pub struct Taped<S> {
    inner: S,
    tape: Tape,
}

impl<S: AudioSource> AudioSource for Taped<S> {
    fn format(&self) -> AudioFormat {
        self.inner.format()
    }

    fn health(&self) -> CaptureHealthStream {
        self.inner.health()
    }

    fn capture(self: Box<Self>) -> CaptureStream {
        let Taped { inner, tape } = *self;
        Box::new(inner)
            .capture()
            .map(move |item| {
                if let Ok(chunk) = &item {
                    tape.add(&chunk.data);
                }
                item
            })
            .boxed()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use myna_orchestrator::WavFileSource;

    fn format() -> AudioFormat {
        AudioFormat::default()
    }

    #[tokio::test]
    async fn a_taped_source_keeps_every_chunk_it_passes_on() {
        let path = wav(&[1, 2, 3, 4, 5, 6]);
        let source = WavFileSource::new(&path)
            .unwrap()
            .with_chunk_seconds(0.0001);
        let tape = Tape::default();
        let passed: Vec<u8> = Box::new(tape.record(source))
            .capture()
            .flat_map(|chunk| futures_util::stream::iter(chunk.unwrap().data.to_vec()))
            .collect()
            .await;
        assert_eq!(passed, [1, 0, 2, 0, 3, 0, 4, 0, 5, 0, 6, 0]);
        assert_eq!(tape.take(), Some((format(), passed)));
        assert_eq!(tape.take(), None, "taken once");
        drop(std::fs::remove_file(path));
    }

    #[test]
    fn an_unstarted_tape_records_nothing_and_a_full_one_stops_at_the_cap() {
        let tape = Tape::default();
        tape.add(&[1, 2]);
        assert_eq!(tape.take(), None, "never started");
        let cap = format().bytes_per_second() as usize * MAX_SECONDS as usize;
        *tape.reel() = Reel {
            format: Some(format()),
            pcm: vec![0; cap - 4],
        };
        tape.add(&[9; 8]);
        tape.add(&[9; 8]);
        let (_, pcm) = tape.take().unwrap();
        assert_eq!(pcm.len(), cap);
        assert_eq!(pcm.get(cap - 4..), Some(&[9u8; 4][..]));
        tape.record(WavFileSource::new(wav(&[1])).unwrap());
        tape.clear();
        assert_eq!(tape.take(), None, "cleared");
    }

    /// A 16 kHz mono S16LE WAV of `samples`, as the record saves one.
    fn wav(samples: &[i16]) -> std::path::PathBuf {
        let pcm: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
        let record = std::env::temp_dir()
            .join(format!("myna-tape-{}", std::process::id()))
            .join("history.jsonl");
        let name = myna_core::history::save_audio(&record, 0, &format(), &pcm).unwrap();
        myna_core::history::audio_dir(&record).join(name)
    }
}
