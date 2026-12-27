# Preface

Quick reference of what each speech backend is and does. Measured facts only; re-measure after code changes.

Read the top-level `.kb/agents.md` file before continuing below.


# Overview

| Backend (snap) | Model | Streams (captions) | Reports language | Idle unload | Notes |
|---|---|---|---|---|---|
| `myna-whisper` | faster-whisper (`base` CPU / `small` GPU default; `tiny`, `large-v3-turbo`, `large-v3` components) | off by default (`streaming=false`, not offered for captions); rolling re-decode + local agreement when enabled | always (detection or session hint) | 300 s CPU, 600 s GPU (`engines/*/engine.yaml`) | ~1.6 s head loss on mid-speech window open in ~1/160 sessions (beam pruning) |
| `myna-whisper` `amd-npu` | Whisper large-v3-turbo Q4 on an AMD XDNA2 NPU (FastFlowLM engine) | no, commit-on-finalize only | yes, the window's | 300 s (engine.yaml) | 2.57% WER on the 82 English goldens, 1.36 s median finalize; keywords add ~1 s median (model-evaluation.md) |
| `myna-parakeet` | Parakeet TDT 0.6B v3 (`int8` default, `fp32`, `gpu-nvidia`) | yes, chunked commit + unstable partials | no native token; adapter uses function-word detection (`myna.core.language`) | 300 s (install hook) | mid-speech window edges collapse ~1 in 3; pad + split + trim ladder recovers |
| `myna-nemotron` | Nemotron streaming (EN; 3.5 multilingual parked) | yes, native (~0.56 s chunks) | sometimes (3.5 trailing `<es-ES>` 3/12) | 300 s (install hook) | unpunctuated output, so spoken punctuation cannot fire after pauses |
| `myna-funasr` | SenseVoice-Small int8 ONNX (CTC, RTF ~0.017) | yes (chunked commit, 0.5 s unstable re-decode) | always (leading tag on drafts and commits; 1-word drafts may mis-tag `en`/`yue`; English is not offered) | 300 s (install hook) | takes setup spoken language else auto-detects; streamed CER 8.9% vs batch 9.1% on FLEURS `cmn` |
| `myna-indicconformer` | IndicConformer Hindi (int8 CTC) | yes, chunked commit + partials | no (single language) | 300 s (install hook) | unpunctuated and uncased; 12.02% WER on FLEURS `hi_in` |


# Important

- Captions and dictation share the backend server and its idle clock: a captions session closes once its source stops delivering audio (the capture's 3 s `SILENCE_TIMEOUT` in `client/myna-audio/src/native/supervisor.rs`, read by `client/myna-desktop/src/captions/follow.rs` as `End::Quiet`), and the model unloads after the backend's idle timeout.
- Captions setups offer only backends with `streaming` on in the speech model catalog (`client/.kb/model-recommendation.md`).
