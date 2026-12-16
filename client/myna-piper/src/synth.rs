//! A voice graph on ONNX Runtime: phoneme ids to samples.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use ort::environment::Environment;
use ort::session::builder::GraphOptimizationLevel;
use ort::session::{Session, SessionInputValue};
use ort::value::Tensor;

use crate::voices::Installed;

/// Why a voice could not read.
pub type Failure = String;

/// A loaded voice.
pub trait Synth: Send {
    /// Mono samples for one sentence's `ids`.
    /// `speed` is 1 at the voice's own pace, 2 twice as fast.
    fn run(&mut self, ids: &[i64], speed: f32) -> Result<Vec<i16>, Failure>;
}

pub trait Load: Send {
    fn load(&mut self, voice: &Installed) -> Result<Box<dyn Synth>, Failure>;
}

/// The voices loaded so far, kept for the next text.
pub struct Cache {
    loader: Box<dyn Load>,
    loaded: BTreeMap<PathBuf, Box<dyn Synth>>,
}

impl std::fmt::Debug for Cache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Cache").finish_non_exhaustive()
    }
}

impl Cache {
    pub fn new(loader: Box<dyn Load>) -> Self {
        Self {
            loader,
            loaded: BTreeMap::new(),
        }
    }

    pub fn voice(&mut self, voice: &Installed) -> Result<&mut dyn Synth, Failure> {
        use std::collections::btree_map::Entry;
        // A refresh mounts a component anew: its path then names the new one.
        let synth = match self.loaded.entry(voice.model.clone()) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => entry.insert(self.loader.load(voice)?),
        };
        Ok(synth.as_mut())
    }
}

/// Peak-normalized signed 16-bit, as Piper writes it.
pub fn samples(audio: &[f32]) -> Vec<i16> {
    let peak = audio.iter().fold(0.01_f32, |peak, s| peak.max(s.abs()));
    audio
        .iter()
        .map(|s| {
            #[expect(
                clippy::as_conversions,
                clippy::cast_possible_truncation,
                reason = "normalized f32 PCM sample scaled to i16 range"
            )]
            let sample = (s / peak * f32::from(i16::MAX)) as i16;
            sample
        })
        .collect()
}

/// One ONNX Runtime per process, from `ORT_DYLIB_PATH` or the library path.
fn environment() -> Result<&'static Environment, Failure> {
    static ENVIRONMENT: OnceLock<Result<Environment, String>> = OnceLock::new();
    let built = ENVIRONMENT.get_or_init(|| {
        let path = std::env::var("ORT_DYLIB_PATH").unwrap_or_else(|_| "libonnxruntime.so".into());
        let builder = ort::init_from(&path).map_err(|e| e.to_string())?;
        let builder = builder.with_name("myna-piper").with_telemetry(false);
        builder.build().map_err(|e| e.to_string())
    });
    built
        .as_ref()
        .map_err(|e| format!("loading ONNX Runtime: {e}"))
}

fn loading(path: &Path, e: impl std::fmt::Display) -> Failure {
    format!("loading {}: {e}", path.display())
}

/// Loads voices on ONNX Runtime, `threads` per voice.
#[derive(Debug)]
pub struct Onnx {
    pub threads: usize,
}

struct Voice {
    session: Session,
    scales: [f32; 3],
    speakers: u32,
}

impl Load for Onnx {
    fn load(&mut self, voice: &Installed) -> Result<Box<dyn Synth>, Failure> {
        let path = &voice.model;
        let mut builder = Session::builder(environment()?)
            .map_err(|e| loading(path, e))?
            .with_optimization_level(GraphOptimizationLevel::All)
            .map_err(|e| loading(path, e))?
            .with_intra_threads(self.threads)
            .map_err(|e| loading(path, e))?
            .with_inter_threads(1)
            .map_err(|e| loading(path, e))?;
        let session = builder
            .commit_from_file(path)
            .map_err(|e| loading(path, e))?;
        let inference = &voice.config.inference;
        Ok(Box::new(Voice {
            session,
            scales: [
                inference.noise_scale,
                inference.length_scale,
                inference.noise_w,
            ],
            speakers: voice.config.num_speakers,
        }))
    }
}

impl Synth for Voice {
    fn run(&mut self, ids: &[i64], speed: f32) -> Result<Vec<i16>, Failure> {
        let tensors = |e| format!("tensors: {e}");
        let length = i64::try_from(ids.len()).map_err(|e| e.to_string())?;
        let input = Tensor::from_array(([1, ids.len()], ids.to_vec())).map_err(tensors)?;
        let lengths = Tensor::from_array(([1], vec![length])).map_err(tensors)?;
        // Piper's length scale is the duration of each phoneme: a faster
        // read is a shorter one.
        let [noise, length, noise_w] = self.scales;
        let scales =
            Tensor::from_array(([3], vec![noise, length / speed, noise_w])).map_err(tensors)?;
        let mut inputs: Vec<(&str, SessionInputValue<'_>)> = vec![
            ("input", input.into()),
            ("input_lengths", lengths.into()),
            ("scales", scales.into()),
        ];
        // A voice of several speakers reads as its first.
        if self.speakers > 1 {
            let speaker = Tensor::from_array(([1], vec![0_i64])).map_err(tensors)?;
            inputs.push(("sid", speaker.into()));
        }
        let outputs = self.session.run(inputs).map_err(|e| e.to_string())?;
        let (_, audio) = outputs.iter().next().ok_or("the voice made no audio")?;
        let (_, audio) = audio
            .try_extract_tensor::<f32>()
            .map_err(|e| e.to_string())?;
        Ok(samples(audio))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn samples_are_peak_normalized_and_silence_stays_silent() {
        assert_eq!(samples(&[0.5, -0.25]), [i16::MAX, -16383]);
        assert_eq!(samples(&[0.0, 0.0]), [0, 0]);
        assert_eq!(samples(&[0.001]), [3276], "noise is not blown up");
    }
}
