# Preface

Read when changing session lifecycle, event semantics, transports, or cross-language compatibility. Consult the implementation and parity tests for exact wire shapes.

Read the top-level `.kb/agents.md` file before continuing below.


# Architecture

## Transport and capabilities

The client owns microphone capture and pushes PCM to the inference backend over WebSocket on a Unix socket. Backends never access audio devices and reject unsupported formats rather than resampling. The only resampler sits at the IE115 transport edge: stock OpenAI clients send 24 kHz, and the adapter receives its native rate.

Before a session, `capabilities.query` returns served models, accepted formats, flags, and `runtime`:

- `streaming` - Whether the adapter commits text while audio still arrives; absent from older servers (decoded as `None` / unknown, not batch).
  A session says when it wants text committed with `commit` (IE115: in `session.update`, beside `audio`): `end` decodes for the text alone and says it in one final after the audio (file jobs: nobody watches their text arrive); `early` commits as soon as the engine can, at some cost in accuracy (captions, which are saved and read aloud as they come). Without it, or on a server that does not know it, the server's own mode stands.
- `runtime` - Informational map of inference libraries and device/execution provider for benchmark provenance; library versions populate only after a model load imports them (never import on the event loop).
- `timestamps` - Whether the backend sends timed segments when a session asks for `timestamp_granularity` (speaker labels need them); absent from older servers (`None`: does not say, not "no"). The fake backend says `false`.
- `version` - The running server's build, from snapd's `SNAP_VERSION`; `None` outside a snap or from older servers. It can differ from what snapd lists after a refresh the server has not restarted for.
- Both languages ignore unknown keys. Drift between components is judged on these fields, never on version strings: store backends legitimately run other versions than the daemon.

## Keywords and model/engine pairs

- **Keywords** - Sessions may pass `keywords` (OpenAI `audio.input.transcription.keywords`: up to 100 entries, 64 chars each; blanks dropped, excess/unsupported rejected with `invalid_parameter`). Supporting servers advertise `keywords` in capabilities and include empty `keywords` in IE115 `session.created`. Clients read the greeting only when sending keywords, dropping them if absent or timed out (2 s) rather than failing the session.
- **Model/engine pairs** - A server offering one model on multiple engines (e.g. GPU and CPU) exposes `<model>@gpu` and `<model>@cpu` in `transcription.model` (`@` only strips `cpu`/`gpu` suffixes; bare `<model>` picks the snap's default). `capabilities.models` lists every pair, default first; single-pair servers keep bare ids. Unknown pairs fail with `model_not_available` (never fallback). Internal-dialect and model-less sessions use the default pair. Same-pair sessions share one loaded copy; different pairs load side by side with independent idle clocks. When multiple pairs exist and memory cost is measured, idle copies unload LRU-first to make room; if it still does not fit, the session fails with terminal `out_of_memory` (preserved as IE115 `error.code`). Server implementation: `server/src/myna/server/{pairs,pool,lifecycle}.py`. The Rust IE115 client resolves `Model.engine` against `capabilities.query` (`pair_for_engine`) and handles `out_of_memory` as a dedicated failure.

## Utterance lifecycle and ingress

A connection may carry multiple committed utterances:

1. Open or reuse a session and wait for readiness.
2. Start capture on activation, gating forwarding until readiness so speech during cold load is retained. The same holds when no model is connected yet (the daemon has just started): the press records at once and the session waits up to 30 s for a provider before it reports "Model not connected" (`Dial` in `myna-desktop`'s `session.rs`); a share that needs a restart, several shares or an unusable one are not waited for. File jobs do not wait.
3. Send PCM, mark end-of-audio on release, and await one terminal outcome.
4. A commit ends the utterance, not the connection; the client decides when to close.
5. A commit may carry `"drop_queued": true` (additive; a server that does not know it drains as usual): the server discards the audio still queued for the adapter, which finishes on what it already took. A stopped file job uses it, so its text so far follows within seconds.

Server ingress ends by **close** (IE115 commit, `session.finish`, or malformed IE115 frame after its error: drains queued audio then ends) or **abort** (client disconnect/EOF, adapter exit, server shutdown: discards queued audio, raises `AudioAborted`, cancels the adapter immediately so no final decode runs for a gone peer). Normalized PCM backlog is bounded to 1 MiB per connection (oversized puts split on whole-frame boundaries); websockets' `max_size` (1 MiB) and `max_queue` (1) bound ingress ahead of it.

On IE115, `input_audio_buffer.committed` is sent on arrival (not after pending decodes), naming the item minted in commit order. Every item is announced via `conversation.item.created` no later than the first frame naming it (after `committed` for client commits; leading for streaming/malformed-frame items), chained by `previous_item_id`.

PCM framing is whole-sample: partial samples carry across appends, and any trailing partial sample at an utterance boundary is discarded with a warning (never padded or carried over).

## Language, warnings, and fault handling

- **Language** - Committed `final` and `done` (IE115 `delta`/`completed`) may carry bare lowercase `language` (e.g. `es`, `yue`), omitted when unknown. Whisper and SenseVoice report natively; Nemotron 3.5 emits trailing tags occasionally; Parakeet v3 uses `myna.core.language.detect_text` (function words over its 25 languages); IndicConformer and English-only models omit it. The Rust client emits `OrchestratorEvent::Language` ahead of text; the daemon routes steps on it. Text that names none (a lone "period." or "OK.") takes the language last detected by that pipeline within five minutes, then the spoken-language setting, then the system language; only text that disagrees with a detection, such as Spanish where English steps are set, stays off them. A step declares `"language": ["any"]` in its `covers` to take every language and is told the one the text is in. `detect_text` names nothing for one word alone.
- **Warnings** - Progress events (IE115 `status`) may carry non-terminal `warning` and `warning_code` (`gpu_unavailable`, `memory_pressure`). Known codes are localized by the client; GPU engines whose CUDA provider cannot open serve on CPU and emit `gpu_unavailable` on ready.
- **Monotonic readiness and capture faults** - Once Ready within an utterance, later loading/preparing reports never re-close the accept gate. Capture faults (open failure, ring overload) are observed immediately even before Ready: with no accepted audio, the session fails immediately; with accepted audio, the client salvages it (draining accepted PCM, sending finish, injecting committed text) and then reports the audio-loss failure as the terminal error (progress deadline arms at the fault).
- **Abort and progress timeout** - Abort travels out of band on both client and server (wire abort = socket drop/EOF, no close frame). `BACKEND_PROGRESS_TIMEOUT` (300 s) arms only after capture ends or end-of-audio is queued (never during live capture, where the capture ring bounds stalls) and resets on any server data frame (excluding keepalive pings) or accepted outbound item; it never caps utterance duration.

## Windowing and transcript semantics

Decode inputs are bounded independently of transcript length using integer sample watermarks; full windows force a cut, commit, and retire to overlap. Batch mode uses the same bounded regions deferred to utterance end (Whisper/FunASR: pause cut armed at 30 s, forced cut at 60 s, 65 s cap; pause cut drops overlap only when the silence run's peak raw VAD frame is <= 0.25x tracked peak-held speech level, else keeps 1 s overlap and 0.5 s hold-back; speech level caps the VAD noise floor at 0.05x; VAD frames tile on exact integer samples; commit watermark stops at the last committed word). No stage caps utterance duration. A chunked commit at a cut withholds its last mark when the adapter asks (`decide_seams`, Parakeet): one more decode over the 3 s before the cut and the next region's first words decides that mark and the next word's capital, since a region heard alone ends every pause on a full stop.

Committed text is append-only and never retracted. Unstable hypotheses are replaceable UI state and never committed as final text.


# Important

- Preserve unknown additive events; make no ordering assumptions beyond the state machine.
- Never send audio before readiness or silently drop captured speech.
- Keep session parameters on the transcription connection; provisioning and persistent configuration are separate control planes.
- Update Python and Rust contract types and their wire-parity tests together.
- IE115 is a subset of the OpenAI Realtime Transcription API. `server/tests/test_openai_realtime_conformance.py` validates every server frame against the pinned `openai` SDK models; any new event/field must be a valid OpenAI one or a declared addition there (16 kHz PCM is the only declared deviation).
- Keep exact event names, JSON fields, and framing in `server/src/myna/core/`, `client/myna-core/`, and their tests rather than duplicating them here.
