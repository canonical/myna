//! Diarization engine abstraction and Nemotron 3 Sortformer implementation.
//!
//! Speaker state lives strictly in RAM for one session and is reset/dropped
//! when the session ends or is aborted. Every session owns its model, so
//! sessions open at once cannot touch each other's state.

use myna_core::diarization::{DiarizationMode, SpeakerTurn};

pub trait DiarizerSession: Send {
    /// Feed S16LE 16 kHz mono PCM bytes. In live mode, returns newly merged
    /// turns when a streaming window completes.
    fn feed_pcm_s16le(&mut self, bytes: &[u8]) -> Result<Vec<SpeakerTurn>, String>;

    /// Finalize the session, return all merged speaker turns, and immediately
    /// clear all speaker state and buffered audio.
    fn finish(&mut self) -> Result<Vec<SpeakerTurn>, String>;
}

pub trait DiarizerFactory: Send + Sync {
    fn model_name(&self) -> &str;
    fn open(&self, mode: DiarizationMode) -> Result<Box<dyn DiarizerSession>, String>;
}

pub mod sortformer_impl {
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex};

    use parakeet_rs::ExecutionConfig;
    use parakeet_rs::sortformer::{DiarizationConfig, Sortformer, StreamingProfile};

    use super::s16le_to_f32;
    use super::{DiarizerFactory, DiarizerSession};
    use myna_core::diarization::{
        DiarizationMode, SAMPLE_RATE_HZ, SpeakerTurn, WINDOW_EDGE_MERGE_GAP_S, merge_adjacent_turns,
    };

    const GONE: &str = "the session's model is gone";

    /// 80 ms frame at 16 kHz, matching Nemotron 3 Diarization's streaming step.
    const LIVE_STEP_SAMPLES: usize = 1280;

    pub struct SortformerFactory {
        model_name: String,
        onnx_path: PathBuf,
        execution: ExecutionConfig,
        /// A loaded model waiting for the next session, so the first
        /// session after start or after a quiet spell opens at once. Only
        /// one is kept: models loaded for extra sessions are dropped.
        idle: Arc<Mutex<Option<Sortformer>>>,
    }

    impl std::fmt::Debug for SortformerFactory {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("SortformerFactory")
                .field("model_name", &self.model_name)
                .finish_non_exhaustive()
        }
    }

    impl SortformerFactory {
        pub fn load(onnx_path: &Path, intra_threads: usize) -> Result<Self, String> {
            let env = parakeet_rs::ort::init()
                .build()
                .map_err(|e| format!("ort init failed: {e}"))?;
            let cfg = ExecutionConfig::new()
                .with_intra_threads(intra_threads)
                .with_environment(env);
            let model = load_model(onnx_path, &cfg)?;
            let model_name = onnx_path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("nemotron-3-diarization-int8")
                .to_owned();
            Ok(Self {
                model_name,
                onnx_path: onnx_path.to_owned(),
                execution: cfg,
                idle: Arc::new(Mutex::new(Some(model))),
            })
        }
    }

    fn load_model(onnx_path: &Path, cfg: &ExecutionConfig) -> Result<Sortformer, String> {
        Sortformer::with_config(onnx_path, Some(cfg.clone()), DiarizationConfig::default())
            .map_err(|e| format!("failed to load {}: {e}", onnx_path.display()))
    }

    impl DiarizerFactory for SortformerFactory {
        fn model_name(&self) -> &str {
            &self.model_name
        }

        fn open(&self, mode: DiarizationMode) -> Result<Box<dyn DiarizerSession>, String> {
            let idle = self
                .idle
                .lock()
                .map_err(|e| format!("diarizer lock poisoned: {e}"))?
                .take();
            let mut model = match idle {
                Some(model) => model,
                None => load_model(&self.onnx_path, &self.execution)?,
            };
            let profile = match mode {
                DiarizationMode::Offline => StreamingProfile::offline(),
                DiarizationMode::Live => StreamingProfile::low_latency(),
            };
            model
                .set_profile(profile)
                .map_err(|e| format!("set_profile failed: {e}"))?;
            Ok(Box::new(SortformerSession {
                mode,
                model: Some(model),
                idle: Arc::clone(&self.idle),
                pcm_buf: Vec::new(),
                live_pending: Vec::new(),
                accumulated: Vec::new(),
                finished: false,
            }))
        }
    }

    struct SortformerSession {
        mode: DiarizationMode,
        model: Option<Sortformer>,
        idle: Arc<Mutex<Option<Sortformer>>>,
        pcm_buf: Vec<f32>,
        live_pending: Vec<f32>,
        accumulated: Vec<SpeakerTurn>,
        finished: bool,
    }

    impl Drop for SortformerSession {
        fn drop(&mut self) {
            self.pcm_buf.clear();
            self.live_pending.clear();
            self.accumulated.clear();
            if let Some(mut model) = self.model.take() {
                model.reset_state();
                if let Ok(mut idle) = self.idle.lock() {
                    idle.get_or_insert(model);
                }
            }
        }
    }

    #[expect(
        clippy::as_conversions,
        clippy::cast_precision_loss,
        reason = "sample counts of an audio session are far below 2^52"
    )]
    fn segs_to_turns<I>(segs: I) -> Vec<SpeakerTurn>
    where
        I: IntoIterator<Item = parakeet_rs::sortformer::SpeakerSegment>,
    {
        segs.into_iter()
            .filter_map(|s| {
                let rate = f64::from(SAMPLE_RATE_HZ);
                let start = s.start as f64 / rate;
                let end = s.end as f64 / rate;
                (end > start).then_some(SpeakerTurn {
                    start,
                    end,
                    speaker: u32::try_from(s.speaker_id).ok()?,
                })
            })
            .collect()
    }

    impl DiarizerSession for SortformerSession {
        fn feed_pcm_s16le(&mut self, bytes: &[u8]) -> Result<Vec<SpeakerTurn>, String> {
            let samples = s16le_to_f32(bytes);
            match self.mode {
                DiarizationMode::Offline => {
                    self.pcm_buf.extend_from_slice(&samples);
                    Ok(Vec::new())
                }
                DiarizationMode::Live => {
                    self.live_pending.extend_from_slice(&samples);
                    if self.live_pending.len() < LIVE_STEP_SAMPLES {
                        return Ok(Vec::new());
                    }
                    let model = self.model.as_mut().ok_or(GONE)?;
                    let mut new_raw = Vec::new();
                    let full_chunks = self.live_pending.len() / LIVE_STEP_SAMPLES;
                    let consume = full_chunks * LIVE_STEP_SAMPLES;
                    for chunk in self.live_pending.chunks_exact(LIVE_STEP_SAMPLES) {
                        let segs = model
                            .feed(chunk)
                            .map_err(|e| format!("sortformer feed failed: {e}"))?;
                        new_raw.extend(segs_to_turns(segs));
                    }
                    self.live_pending.drain(..consume);
                    if new_raw.is_empty() {
                        return Ok(Vec::new());
                    }
                    self.accumulated.extend(new_raw);
                    self.accumulated = merge_adjacent_turns(
                        std::mem::take(&mut self.accumulated),
                        WINDOW_EDGE_MERGE_GAP_S,
                    );
                    Ok(self.accumulated.clone())
                }
            }
        }

        fn finish(&mut self) -> Result<Vec<SpeakerTurn>, String> {
            if self.finished {
                return Ok(Vec::new());
            }
            self.finished = true;
            let model = self.model.as_mut().ok_or(GONE)?;
            let result = match self.mode {
                DiarizationMode::Offline => {
                    let audio = std::mem::take(&mut self.pcm_buf);
                    if audio.is_empty() {
                        Ok(Vec::new())
                    } else {
                        model.reset_state();
                        model
                            .diarize(audio, SAMPLE_RATE_HZ, 1)
                            .map(|segs| {
                                merge_adjacent_turns(segs_to_turns(segs), WINDOW_EDGE_MERGE_GAP_S)
                            })
                            .map_err(|e| format!("sortformer diarize failed: {e}"))
                    }
                }
                DiarizationMode::Live => {
                    if !self.live_pending.is_empty() {
                        let tail = std::mem::take(&mut self.live_pending);
                        let segs = model
                            .feed(&tail)
                            .map_err(|e| format!("sortformer tail feed failed: {e}"))?;
                        self.accumulated.extend(segs_to_turns(segs));
                    }
                    let flushed = model
                        .flush()
                        .map_err(|e| format!("sortformer flush failed: {e}"))?;
                    self.accumulated.extend(segs_to_turns(flushed));
                    Ok(merge_adjacent_turns(
                        std::mem::take(&mut self.accumulated),
                        WINDOW_EDGE_MERGE_GAP_S,
                    ))
                }
            };
            model.reset_state();
            result
        }
    }
}

/// Decode little-endian 16-bit signed PCM bytes to normalized f32 samples.
fn s16le_to_f32(bytes: &[u8]) -> Vec<f32> {
    bytes
        .chunks_exact(2)
        .filter_map(|b| <[u8; 2]>::try_from(b).ok())
        .map(|b| f32::from(i16::from_le_bytes(b)) / 32768.0)
        .collect()
}
