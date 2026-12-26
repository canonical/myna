# Preface

Read this file before changing the Rust workspace, including capture, session orchestration, desktop integration, HUD behavior, or client settings.

Read the top-level `.kb/agents.md` file before continuing below.

# Overview

The client is a Rust workspace that turns activation events into bounded microphone capture, drives a backend session, and injects committed text into the previously focused application. The orchestrator stays independent of concrete transports and desktop services.

# Important

- The toolchain is pinned in `rust-toolchain.toml` for the workshops, CI and the client snap; bump it in its own commit and fix what `make check` reports. The myna-config deb builds with each series' distro rustc instead (1.91 on noble), so code must not need anything newer.
- Verify with `make lint-client test-client` (add `make mutate-client MUTATE='-p <crate> -f <file>'` for a suite whose strength is in doubt); the repository-wide rules are in the root `.kb/verification.md`.

# Directory

- `myna-core/` - Pure audio, event, wire, retraction, text-diff, socket, and language/locale types (zero GLib/GIO or regex dependencies).
- `myna-graphs/` - Processing graphs, topology, step solver, text-provider wire, and declarative step options (depends on `myna-core`, zero GLib/GIO).
- `myna-settings/` - GSettings/GIO persistence, dictation history, captions look, and session-locale adapters (depends on `myna-core` and `myna-graphs`).
- `myna-platform/` - Desktop-neutral contracts (session and profile, text input, activation, appearance, components, status surface placement) and their conformance kit.
- `myna-platform-linux/` - The toolkit-free Linux backends of the `myna-platform` contracts, one feature each: `inject` (IBus and fcitx5 text injection, focus rules, mock), `activation` (GNOME media-keys, Xfce xfconf, Plasma kglobalaccel) and `components` (GNOME extension, Xfce and Plasma IBus setup, command runner). The daemon, Settings and any command-line tool compose them.
- `myna-freedesktop/` - Backends over freedesktop.org services shared by the HUD and Myna Settings (the settings portal's appearance, bounded bus calls) and the private-bus test kit.
- `myna-audio/` - Native PipeWire capture, device discovery, one-shot playback, media-file decoding to 16 kHz mono PCM (`media`) and, behind the `cues` feature, the session cue sets.
- `myna-clock/` - `sleep`, `timeout`, `interval` and `Timer`: every wait client code makes goes through it, because a leap of tokio's timer clock (a paused and thawed VM) fires tokio's own timers early or 30 s late. `make lint-clock` bans `tokio::time` timers elsewhere outside tests; tests keep the paused clock.
- `myna-orchestrator/` - Session and residency state machines plus boundary traits.
- `myna-providers/` - Clients of the speech-adjacent providers (`myna-text-v1` catalog and steps, `myna-voice-v1`, `myna-diarization-v1`, engine scan), the headless run of a processing graph on text, output delivery and the held-text rules; no desktop session, bus or toolkit.
- `myna-cli/` - The `myna` command line: `config`, `status`, `toggle`, `devices`, `models`, `dictate`, `captions`, `speak`, `transcribe`, `process` and the `testbed` driver; the public `--json` contract is in `myna-cli/.kb/cli-contract.md`.
- `myna-desktop/` - Desktop activation, injection, state publication, and the daemon's pipeline (history record, file jobs, activity) around `myna-providers`.
- `myna-hud/` - Focus-safe dictation status renderer.
- `myna-captions/` - Live-captions GTK window.
- `myna-text/` - The `myna-text-v1` provider the text-model snaps run: the models installed beside it, behind a Unix socket.
- `myna-piper/` - The `myna-voice-v1` provider the `myna-piper` snap runs: Piper voice graphs on ONNX Runtime, phonemized by `espeak-ng`.
- `myna-diarization/` - The `myna-diarization-v1` provider the diarization snap runs: Nemotron 3 Diarization behind a Unix socket.
- `myna-config/` - Myna Settings, the unconfined GTK onboarding and configuration application.
- `myna-control/` - Settings' GTK-free control plane: domain, presenters, the `PackageRuntime` port and the snap adapter behind it.
- `data/` - Shared schemas and packaged client data.
- `fcitx5-addon/` - The C++ addon fcitx5 loads so the daemon can type through it; built by the myna-config deb.
- `build-support/` - Build-script logic shared across crates: the `MYNA_VERSION` the binaries report, `dev/version.sh`'s.

# Documents

- `.kb/audio-capture.md` - Capture ownership, buffering, format, and privacy invariants.
- `.kb/crate-architecture.md` - Cargo dependencies and runtime integration boundaries.
- `.kb/desktop-integration.md` - Activation, focus, injection, and indication behavior.
- `.kb/model-recommendation.md` - How the recommended model family follows the user's language.
- `.kb/processing-graphs.md` - Provider-declared text steps, the solver, the daemon's pipeline, held text and the record.
- `.kb/platform-layer.md` - The porting layer: contracts, profile selection, capabilities, conformance, where backends live.
- `.kb/runtime-settings.md` - Persisted client settings, streaming mode, and live reload.
- `myna-providers/AGENTS.md` - Provider clients, the headless graph run, delivery and held text, shared by the daemon and the CLI.
- `myna-control/AGENTS.md` - The `PackageRuntime` port, runtime capabilities and what stays inside the snap adapter.
- `myna-config/AGENTS.md` - Privilege paths, plan executor, and refresh budget of Myna Settings.
