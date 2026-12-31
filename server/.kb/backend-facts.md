# Preface

Quick reference of what each speech backend is and does. Measured facts only; re-measure after code changes.

Read the top-level `.kb/agents.md` file before continuing below.


# Overview

| Backend (snap) | Model | Streams (captions) | Reports language | Idle unload | Notes |
|---|---|---|---|---|---|
| `myna-whisper` | faster-whisper (`base` CPU / `small` GPU default; `tiny`, `large-v3-turbo`, `large-v3` components) | off by default (`streaming=false`, not offered for captions); rolling re-decode + local agreement when enabled | always (detection or session hint) | 300 s CPU, 600 s GPU (`engines/*/engine.yaml`) | ~1.6 s head loss on mid-speech window open in ~1/160 sessions (beam pruning) |
| `myna-whisper` `amd-npu` | Whisper large-v3-turbo Q4 on an AMD XDNA2 NPU (FastFlowLM engine) | no, commit-on-finalize only | yes, the window's | never, RAM floor (engine.yaml) | 2.57% WER on the 82 English goldens, 1.36 s median finalize; keywords add ~1 s median (model-evaluation.md) |
| `myna-parakeet` | Parakeet TDT 0.6B v3 (`int8` default, `fp32`, `gpu-nvidia`) | yes, chunked commit + unstable partials | no native token; adapter uses function-word detection (`myna.core.language`) | never, RAM floor | mid-speech window edges collapse ~1 in 3; pad + split + trim ladder recovers |
| `qualcomm-npu` adapter (`make install`, no snap engine) | Parakeet TDT 0.6B v3 in fp16 on a Snapdragon X NPU (`myna.testbed.qualcomm_npu`) | yes, as `myna-parakeet`; cuts at 10 s / 18 s, one 20 s encoder window | as `myna-parakeet` | 300 s (profile) | LibriSpeech test-clean 1.98% WER, int8 CPU engine 2.10% (`.kb/model-evaluation.md`); English only; no language guard (it would run on the CPU) |
| `myna-nemotron` | Nemotron streaming (EN; 3.5 multilingual parked) | yes, native (~0.56 s chunks) | sometimes (3.5 trailing `<es-ES>` 3/12) | never, RAM floor | unpunctuated output, so spoken punctuation cannot fire after pauses |
| `myna-funasr` | SenseVoice-Small int8 ONNX (CTC, RTF ~0.017) | yes (chunked commit, 0.5 s unstable re-decode) | always (leading tag on drafts and commits; 1-word drafts may mis-tag `en`/`yue`; English is not offered) | never, RAM floor | takes setup spoken language else auto-detects; streamed CER 8.9% vs batch 9.1% on FLEURS `cmn` |
| `myna-indicconformer` | IndicConformer Hindi (int8 CTC) | yes, chunked commit + partials | no (single language) | never, RAM floor | unpunctuated and uncased; 12.02% WER on FLEURS `hi_in` |


# Important

- Captions and dictation share the backend server and its idle clock: a captions session closes once its source stops delivering audio (the capture's 3 s `SILENCE_TIMEOUT` in `client/myna-audio/src/native/supervisor.rs`, read by `client/myna-desktop/src/captions/follow.rs` as `End::Quiet`), and the model unloads after the backend's idle timeout.
- Captions setups offer only backends with `streaming` on in the speech model catalog (`client/.kb/model-recommendation.md`).

- Idle policy: a CPU or NPU engine has no idle timer (`sleep-idle-seconds` 0): its model stays loaded and `--memory-floor-mb` (1024) unloads a copy idle for 5 minutes or more only while free RAM is under the floor (`pool.relieve`). `qualcomm-npu` keeps a 300 s timer: it loads in a few seconds, a suspend with the model on the NPU is untested, and an NPU error there would cost the engine until the next boot. A CUDA engine keeps a timer (300 s, Whisper 600 s) because video memory is shared with other GPU users and the floor reads RAM. `MYNA_PRELOAD=1` makes a server load at start; the daemon sets it for the speech engines the setups name, else the first by name.
