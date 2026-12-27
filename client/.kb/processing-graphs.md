# Preface

How text flows through a processing graph: the step model, solver, daemon pipeline, held text, outputs, history, long steps, file transcription, and the `myna-text` provider. Read before changing `myna_graphs::{text,text_wire,graphs,graph_store}`, `myna_settings::history`, `myna-providers`' `text/`, `deliver.rs` and `hold.rs`, `myna-desktop`'s `process/`, or `myna-text`.

Read the top-level `.kb/agents.md` file before continuing below.


# Important

- The client knows no step by name: a step is a task string resolved from provider `capabilities` over `myna-text-v1`. Adding a step or model is a provider change; only a new `Class` is a client change.
- Model outputs are validated by `Class`, never trusted: `edit` (`conservative_edit` in `myna-providers/src/text/check.rs`: only drops, recases, repunctuates; never drops a lone negation or >50% of words), `format` (digits, symbols, newlines, never new words; terminals get spaces for newlines unless the user turned on `terminal-newlines` (off by default; control characters other than a line feed stay spaces)), `translate`/`transcode` (plausible length). Failed, late, or rejected steps pass their input through unchanged: processing never loses text.
- Never log dictated text or model answers (counts and kinds only; provider refusals may quote text and are not logged).
- `DraftText` and `DraftTail` are the only bus properties that carry dictated text, and only while a graph holds it back.


# Architecture

## Steps, solver, and storage

`myna_graphs::text`: an `Implementation` declares task, `Class`, input/output `Tongue` (language + optional script), installed state, latency, and quality. `solve` routes each `Step` (task + optional `to` target) from the prior type, inserting transcoders when needed, minimizing: downloads, model hops, converter hops, latency, lost quality. Settings and daemon share this solver. `language::dictated` maps unset language to English and Chinese to script `mixed` until converted.

The single `graphs` GSettings key (`myna_graphs::graphs::KEY_GRAPHS`, re-exported by `graph_store`) stores a versioned JSON document. `myna_graphs::graph_store::parse` reads versions 1 and 2 through a pure migration chain, returning `ReadOutcome::{Unset, Current, Newer, Invalid}`; `to_json` always writes `CURRENT_VERSION` (2), with node/link topology. Only the empty key is unset. Future-version bodies are opaque: callers must preserve them, not overwrite them with defaults. Reading never writes. `myna_settings::graphs` reads and writes it for the daemon and Settings: a newer document is never overwritten, and a setup `to_graph` cannot show is left out on reading and kept on writing, and so is its desktop shortcut (`graphs::unshown`, `setup_keys::reconcile_stored`). No separate v2 key exists. The migration is one-way, by decision (Charles, 2026-12-18, an edge build): a Myna older than the versioned store reads a v2 document as unset, shows the ready-made setups, and its next write replaces the user's. Going back to such a build loses the setups; only builds that know `ReadOutcome::Newer` protect a newer document. `active-dictation-graph` is stored separately so switching does not rewrite the list. `myna_settings::graphs::write` updates both in one apply (`change-event` wakes once). Unset `graphs` yields `graphs::presets` (As spoken, Clean and tidy [active], Translate, Interpreter); graphs keep their `preset` id for "Modified"/Reset. `processing-history` (`b`, off) enables the record; `speech-model` sets the default speech snap. None of `graphs::KEYS` renders as a generic row in Settings.

## Stored setups schema versions

The storage contract lives in `client/myna-graphs/schemas/graphs.schema.json`.
It describes all supported document versions, including optional fields and
serde defaults. Unknown fields are accepted, matching serde; topology validation
and provider resolution are separate from document-shape validation.

To add a version:

1. Bump `graph_store::CURRENT_VERSION` and make `to_json` serialize that shape.
2. Retain the older typed document variants and add a pure, adjacent migration
   step (v1 -> v2 -> v3, never v1 -> v3). Extend header dispatch and the chain;
   no GSettings access or storage writes belong in a migration.
3. Add `tests/fixtures/vN.json` and a fixture test for the new migration step,
   asserting its complete result and current-version round trip. Keep every
   older fixture and the newer/invalid read-outcome tests.
4. Add the new document branch and definitions to `graphs.schema.json`, retaining
   every supported older version. Update the newer-version fixture and add
   invalid fixtures for the new shape. `dev/test_graphs_schema.py` validates each
   version's fixture and rejects newer/invalid fixtures in `make test-dev` and
   `make check`; `dev/checks/check.py` selects this gate for graph-crate changes.
   The host gate uses `dev/graphs_schema.py`'s strict stdlib Draft-07 subset:
   unsupported keywords fail loudly, even in unused definitions. Extend that
   validator and its tests if introducing a new keyword. When available,
   `jsonschema` additionally checks the schema and cross-checks the fixtures;
   it is not a required host dependency.
5. Run the client tests and patch-coverage gate. Wire consumers separately so a
   newer document remains intact and produces a newer-Myna notice.

## Outputs and delivery

Dictation, captions (`enabled-caption-graphs`), and file-transcription graphs all run:

- **Type** - Standard IBus injection. A setup with File, Clipboard, or Speak and no Type types nothing (`Processor::types == false`) and acquires a detached target so focus loss/secure fields/no focused field never cancel it. With Type beside other outputs, focus loss stops typing and finalizes capture while still delivering to the other outputs.
- **File** - Settings picks a file (save chooser for new, open chooser for existing/append) and hands it to the daemon: a confined daemon (its `Packaging` property carries a `portal_app_id`, `snap.myna` for the snap) gets it through the document portal (`file_grant.rs`, `Documents.AddFull`, persistent rw under `/run/user/<uid>/doc/<id>/<name>`; no `personal-files` plug), an unconfined one opens the file where it is. The daemon appends one line per dictation to `grant` (`myna-providers/src/deliver.rs`; inside a sandbox only the grant, unconfined also the file's own path); missing/revoked grants show a recoverable notice and never lose the dictation.
- **Clipboard** - Trimmed final text copied after session end (`deliver::copy`, before Speak) via `myna_platform::clipboard::Clipboard`.
- **Speak** - Final text read aloud after capture closes (`deliver::speak`) via `myna_platform::speech::Speaker`, in `Graph::voice` or one picked for the text's language. Only the first Speak output's own steps run (`pipeline::for_speaking`, used by the Interpreter preset).

## Voices

Voice snaps (`voice_wire::CURATED`, `ROLE=voice` on the same content plug) answer `myna-voice-v1` (`myna_core::voice_wire`). `myna-providers/src/voice.rs` asks for the voices at each read-aloud, `voice_wire::pick` takes the setup's voice only when it reads the text's language, and the audio plays on Myna's own PipeWire stream, one text after another. A dictation press hushes it (`Speaker::hush`), or the microphone would hear Myna and type it. With no voice snap connected the notice says to install or connect one in Settings (`SpeakError::NoVoiceProvider`), with one connected but none for the language to add one (`NoVoice`): the confined daemon cannot tell an uninstalled snap from an unconnected one, Settings can. Settings installs `myna-piper` and its `voice-*` components like a text provider (`text_install`, the set-up allowlist in `apply_plan.rs`): the Plugins page's Voices group lists the voices it offers (`voices::OFFERS`, checked against `piper-snap`), and a setup's Voice row with no voice for its language says why (`voices::missing`) and carries the one fix, Install (the snap with the language's voice, or the voice alone) or Connect.

Speech Dispatcher is deliberately not used, not even as a fallback: its one queue is shared with the screen reader, and a read-aloud there delays Orca's feedback until it ends.

## Myna Settings UI

Settings has four tabs: Dictation, Captions, Transcribe, Diagnostics. Each kind tab lists its own setups (`processing_ui.rs` for Dictation, `kind_tabs.rs` for Captions and Transcribe) with `Add Setup` in the list header; activating a setup row opens the single setup editor (`graph_editor_ui.rs`, backed by shared controls in `graphs_ui/` and GTK-free `graphs_view.rs`). Dictation also carries a `Plugins` row below the setups list that opens `plugins_ui.rs`. Multiple speech snaps stay connected side by side: each setup runs its chosen model (else `speech-model`, else the sole connected backend).

- **Catalog & Add Step** - `addons::merged` overlays connected providers' `TextModels` with shipped `data/addons.json` (generated by `dev/sync-components.py --catalog --labels`, checked by `lint-snaps`). `text::CURATED` restricts which snaps Settings installs/removes. `graph_edit.rs` and `step_view` keep graph decisions out of GTK; Add Step offers only steps that change text at the latest valid slot without breaking existing steps. A task that declares `needs_marked_commands` (spoken punctuation) is not offered to a setup whose speech model declares `marks_spoken_commands: false` in its `speech.json` (Nemotron: 0 of 50 spoken commands fired); a setup that already has the step keeps it, stored and shown as before, and it simply never fires.
- **Plugins page (`plugins_ui.rs`)** - Single place to install/remove speech models and text add-ons (polling snapd download %; prompting before removing a plugin a setup depends on, or the speech model in use: another installed one, the recommended first, takes over before the removal, which only follows a switch that took). An installed model's row says its disk use, summed from `/var/lib/snapd/snaps` because snapd's API names the current component for every kept revision, and its memory now. Settings calls `ScanTextModels` and `ScanModelEngines` on opening, on window focus and when a provider changes, and restarts the daemon after installs (if idle) to work around snapd#2175592 promptly.
- **Per-setup engine** - `Model.engine` (`cpu`/`gpu`) maps to `transcription.model` via `pair_for_engine` over `capabilities.query`. The daemon publishes `ModelEngines` (`myna-providers/src/engines.rs`) only when asked with `ScanModelEngines`, and opens no connection to a backend while Settings is closed; Settings renders "Runs on" and memory warnings (`engine_row.rs`) for multi-engine models. `out_of_memory` fails the session in the server's words (captions report once and wait for source change).

## Daemon pipeline, holding, history, and captions steps

`process::providers` discovers connected text providers (`ROLE=text` on `CURATED`), queries capabilities (including uninstalled models), and builds implementations. `Pipeline` rescans in the background on press and `ScanTextModels`, warms active models, and routes each piece within `STEP_BUDGET` (all or nothing).

`myna-providers/src/hold.rs` (the bus view stays in `myna-desktop/src/hold.rs`): when a graph has an active step, text is held out of the field until settled (everything before the last finished sentence + in-progress sentence), processed, and typed; remaining text flushes at end (including after failure, dropped only on cancel). `DraftText`/`DraftTail` show held text instead of preedit, in a bubble above the HUD pill: drawn by the GNOME extension (`draft.js`), and by `myna-hud` itself where it is its own host (`--host x11|layer-shell`, `myna-hud/src/bubble.rs`, the same text rules in `draft.rs`), as part of the pill's window so the host's bottom anchor keeps it above the pill. The HUD renders that text and never logs it.

Bus properties: `ActiveChain` (wire name, writable), `TextModels` (JSON `text_wire::Served`), `Voices` (JSON `voice_wire::Voice` list), `DraftText`/`DraftTail`. History (`history::path`, mode 600, pruned on append per `processing-history-keep` / `processing-history-keep-unit`, wire key `chain`) stores one entry per dictation with `delivered` outcomes and one step per step of the chain, however many pieces it ran on (`Entry::add_piece`: `input`/`output` joined across pieces, a piece whose answer was not used passing its text on and keeping it in `rejected`, `ms` summed, `pieces`/`used` counted; records kept one step per piece are merged on read), and `audio`, the name of its microphone recording: a mode-600 WAV in `history::audio_dir` (`history::save_audio`, from `myna_providers::tape`), gone with its line on expiry or Clear; Past Dictations opens it with Play Recording. Past Dictations (`past_dictations_ui/`) diffs via `myna_core::word_diff` with accessible text descriptions.

Captions steps (`captions_steps.rs`) route on `OrchestratorEvent::Language` (falling back to setup/system language). Drafts throttle to `DRAFT_GAP` (backing off to `PROBE_EVERY` after two late replies). When a source stream closes, its words stay in `Captions` (`playing: false`) for fade-on-pause, and the next session starts clean (`Follow::forget`); pauses/rotations/retries keep words.

With Label speakers on, a captions setup's files name the speaker of every line (`captions/labels.rs`). Files are only ever added to, so a committed word waits for a live speaker turn that covers it, 3 s at most, and everything held is written when the session ends. The overlay and Read aloud wait for nothing, and Read aloud never hears a label. Numbers start again with each backend session, in order of who spoke first. A setup with steps saves unlabelled text: the steps' answers have no word times. Without a diarization provider or word times the text is saved plain.

A captions setup with Read aloud (`captions_speech.rs`) reads sentences as the speaker finishes them, not as the model commits them: Parakeet commits continuous speech only at a pause after 15 s (`stream-arm-seconds`), in bursts, while its drafts stay within about a second of the speaker. `Transcript::settle_agreed` takes the closed sentences two drafts in a row agree on as committed, `past_early` cuts them from later drafts and lines the backend's commit up with them word by word, so nothing is read twice. Streaming-first backends (Nemotron) already commit within a second, so this adds nothing there. A Caption's `overlay` says whether the setup has Captions on screen; both overlays (the shell extension, `myna-captions`) skip one that has not.

## Spoken retractions

`myna_core::retraction` is the one rule for "scratch that", shared by the cleanup step, the hold and the `edit` check. Its cues and lead-ins are `myna-core/data/retraction/<tag>.conf` (built in: the daemon cannot read the text snap's tables), with `[examples]` the tests run, retracting and literal for every cue; non-English files are `status = draft` and are not applied until a speaker reviews them. Reviewed tables are matched whatever the language, each cue with its own file's lead-ins; a lead-in written with a comma ("não,") counts only with a mark after it; unspaced scripts have none. A cue with no mark before it (a model that punctuates nothing mid-dictation) is typed as said: it reads the same as "I had to scratch that", and a wrong deletion loses speech. The cleanup step that applies it covers English only.

## Step settings and long steps

- **Step settings** - Providers declare `options` in `tasks.json` (`myna_graphs::step_options`); Settings renders one generic page (`step_options.rs` / `step_options_ui/`). Values live in step `params` (defaults omitted; solver `language`/`to` win clashes; providers validate and reject invalid options). Language tables store user diffs (`myna_graphs::table_diff`, keyed `table.<lang>`) over provider-shipped rows. Secrets go to the desktop keyring (`secret_store.rs`); daemon read (`password-manager-service`) is not yet wired.
- **Long steps** - Providers declare `budget_ms` (clamped to 30 min, default `STEP_BUDGET` 1 s) and stream `{"progress": {"status", "percent"}}` lines when `progress: true` (`Model::run_reporting`). `myna-providers/src/activity.rs` tracks them and `myna-desktop/src/activity.rs` publishes `Activity` and `Announcement` JSON per `client/myna-core/data/activity.json` (announcements asked of a toplevel/dialog; GTK 4.24 emits no AT-SPI for pills/labels). Once listening ends (`Activity::wants_escape`), Escape is grabbed via `session_keys`: one press skips the step (`SkipStep`), two within `escape_window_ms` cancel (`Cancel`). `Toggle` while post-processing reports what is running (`Tracker::busy`). Test feature: `myna-text` `test-steps` `slow` kind (never shipped).

## The `myna-text` provider

`myna-text` scans `--models` for `myna-text-model.json` and `--catalog` for uninstalled component manifests + `tasks.json`. Kinds: `commands` (language-agnostic engine over `<tag>.conf` tables; spoken punctuation/layout; sentence marks off by default in `sentence` group; commands go first in a graph), `format` (English rules: numbers, email/URL, emoji), `opencc` (`text.script`), `disfluency-tagger` (`text.cleanup`: English stutter/pause rule + MiniLM ONNX via `ORT_DYLIB_PATH`), `bergamot` (`text.translate`, `myna-bergamot` child). Models lazy-load on first `warm`/`run` and return refusals rather than crashing. Real-model tests: `MYNA_TAGGER_MODEL` / `MYNA_BERGAMOT_MODEL` in `tests/real_models.rs`.

## Transcribing a file

Files dropped on Settings or opened via `com.canonical.Myna.Transcribe.desktop` (`myna-config %F`) are decoded unconfined in Settings (`gst-discoverer-1.0` + `gst-launch-1.0` to 16 kHz mono S16LE) and piped to the daemon via `TranscribeFile(setup, name, h)` so daemon confinement does not expand. Pipe backpressure tracks progress; closing the pipe ends the audio and the backend recognises what was sent (up to a minute of backlog). Stop first calls `StopFile`, which raises `FileJobs::hurry`; the end of the audio then goes out as an IE115 commit with `drop_queued`, and the server discards the audio still queued, finishes what the model already took and answers, so the text heard so far follows within seconds on Parakeet and after one more decode of the held window on Whisper. A server that ignores `drop_queued` drains as before; a backend silent for 45 s after Stop (or after its last word) is given up on with the text heard so far. `FileJobs` queues one job (idle-only; dictation key dropped while running); `Pipeline::prepare` runs `PcmPipe` offline with only the setup's Clipboard and File outputs (defaulting/falling back to a portal-granted `~/Documents/Myna/<name>.txt` so transcripts are never lost) and reports `FileResult` JSON.
