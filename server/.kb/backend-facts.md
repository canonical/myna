# Preface

One table of what each speech backend is and what it can do, so a question
like "can FunASR caption?" takes one lookup. Measured facts only, with the
date; re-measure before relying on a row that has changed code under it.

Read the top-level `.kb/agents.md` file before continuing below.

# Overview

| Backend (snap) | Model | Streams (captions) | Reports language | Idle unload | Notes |
|---|---|---|---|---|---|
| myna-whisper | faster-whisper (small default; large-v3-turbo, base, tiny, large-v3 components) | yes, rolling re-decode + local agreement | always (detection) | 300 s CPU, 600 s GPU (`engines/*/engine.yaml`) | silent loss of ~1.6 s at a window opened mid-speech in ~1/160 sessions (2026-12-05, `whisper-silent-head-loss` task) |
| myna-parakeet | Parakeet TDT 0.6B v3 (int8 default, fp32, gpu-nvidia) | yes, chunked commit + unstable partials | never (0 of 24 clips, 6 languages); the adapter names it from function words (`myna/core/language.py`) | 300 s (install hook) | windows opened or ended mid-speech decode to nothing ~1 in 3; split + trim ladder recovers (2026-12-05) |
| myna-nemotron | Nemotron streaming (EN; 3.5 multilingual parked) | yes, native | sometimes (3.5 trailing `<es-ES>` 3 of 12) | 300 s | writes no punctuation marks, so spoken punctuation cannot fire after its pauses |
| myna-funasr | SenseVoice-Small int8 ONNX (CTC, RTF ~0.017) | yes since 2026-12-05 (chunked commit, 0.5 s unstable re-decode) | always (leading tag, 13 of 13), on drafts and commits; a one-word draft may be tagged `en` or `yue` | 300 s | told the setup's spoken language, else auto-detects; streamed CER 8.9 % vs batch 9.1 % on FLEURS cmn |
| myna-indicconformer | IndicConformer Hindi | yes | no (one language) | | |

# Important

- Captions and dictation share the backend server and its idle clock: a
  captions session closes after ~5 s of no sound (`client/myna-desktop/src/captions.rs`
  timings), then the backend unloads after its idle time; the first words after
  a longer pause wait for the reload.
- A captions setup offers only backends that stream
  (`ModelFamily::streams_by_default`, `client/myna-core/src/language.rs`).
