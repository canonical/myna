# Preface

Read before changing how Myna talks to its providers or runs a processing graph outside a desktop session.

Read the top-level `.kb/agents.md` file before continuing below.

# Overview

The reusable half of what the daemon did inside `myna-desktop`: the same code serves the daemon, the `myna` command line and batch tools. It has no D-Bus, IBus, toolkit or packaging knowledge: a caller passes the `ProviderTrust` and `Packaging` of the packaging it runs in. The dictation session loop lives here too, so a command-line `dictate` and the daemon run the same controller; `myna-core/tests/layering.rs` keeps this crate and `myna-cli` from depending on the daemon or a GUI crate.

# Important

- Never log dictated text or model answers, only counts and kinds (`.kb/processing-graphs.md`).
- Notices (`deliver.rs`) are worded through the process's default gettext domain; the daemon lists the file in its `po/POTFILES.in`, as it does `controller/`, `indicator.rs`, `pipeline/`, `activity.rs` and `files.rs`, which carry the daemon's other strings. Add no other user-facing strings here.
- Reporting and cancelling a long step go through the `Progress` trait: the daemon's `Tracker` implements it, a command line passes none.
- The run of a graph on text is `text::process`; warming cold models first is `text::warm`. The warm-up, catalog refresh and record are `pipeline::Pipeline`'s.

# Directory

- `src/text/` - `myna-text-v1`: wire, catalog of what providers serve, planning and `process`.
- `src/voice.rs` - `myna-voice-v1` client and the `Speaker` that plays on PipeWire.
- `src/diarization.rs` - `myna-diarization-v1` client, live tee, and `label` (speaker-labelled transcript).
- `src/noise.rs` - Room-noise rules for lone interjections in unvoiced audio.
- `src/engines.rs` - What each connected speech model offers.
- `src/deliver.rs` - Outputs other than typing: file, clipboard, read aloud.
- `src/hold.rs` - Which held text is settled, and the `DraftView` seam.
- `src/progress.rs` - `Progress`, `Ending`, `Cancel`.
- `src/controller/` - `DesktopController`: trigger edges, injection, held text and the indicator for one dictation after another.
- `src/pipeline/` - `Processor` and `Pipeline`: the graph on each piece of text, outputs, the dictation's record.
- `src/files.rs`, `src/activity.rs`, `src/tape.rs`, `src/live.rs`, `src/indicator.rs` - file jobs, the activity tracker, the microphone tape, re-read settings, the `Indicator` boundary.
