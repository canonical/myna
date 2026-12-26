# Preface

Read when deciding where code or project knowledge belongs, or when changing boundaries between the Rust client, Python server, and snap packages.

Read the top-level `.kb/agents.md` file before continuing below.


# Overview

Myna is intentionally polyglot: Rust for native desktop and audio integration, Python for ML inference and evaluation, and strict snaps as the deployment boundary between them.


# Architecture

## Rust client

`client/` is one Cargo workspace:

- `myna-clock` - Waits and intervals that a leap of tokio's timer clock cannot move; client code takes every timer from it (`make lint-clock`).
- `myna-core` - Shared audio, session, event, language, packaging-identity and wire types; no GLib, no packaging.
- `myna-graphs` - Processing graphs, topology and step solver.
- `myna-settings` - The GSettings keyfile store, history and session locale.
- `myna-providers` - Provider clients, graph runs, output delivery and the dictation session loop, shared by the daemon and the `myna` CLI.
- `myna-control` - Settings' toolkit-free control plane: domain, presenters and the `PackageRuntime` port with its `SnapRuntime` and `NativeRuntime` adapters.
- `myna-platform-linux` - Toolkit-free Linux injection, shortcut and component backends.
- `myna-platform` - Desktop-neutral contracts and conformance suites.
- `myna-freedesktop` - Shared freedesktop.org backends (Settings portal, bounded bus helpers, private-bus test kit).
- `myna-audio` - Native PipeWire capture, device discovery, and cue playback.
- `myna-orchestrator` - Wire-agnostic session and model-residency state machines.
- `myna-cli` - The `myna` command line and its `testbed` driver.
- `myna-desktop` - Desktop activation, controller, IBus injection, captions, processing pipeline, and D-Bus service.
- `myna-hud` - Focus-safe GTK dictation status renderer.
- `myna-captions` - Live-captions GTK window.
- `myna-config` - Unconfined Myna Settings GTK app and `myna-hud-host` supervisor (packaged in `myna-config-deb/`).
- `myna-text` - `myna-text-v1` text-model provider daemon (packaged in `text-snap/` and `translation-snap/`).
- `myna-piper` - `myna-voice-v1` voice-model provider daemon (packaged in `piper-snap/`).
- `myna-diarization` - `myna-diarization-v1` provider daemon (packaged in `diarization-snap/`); wire types come from `myna-core`.

`client/fcitx5-addon/` is the C++ fcitx5 addon the daemon types through, outside the workspace and built by the `myna-config` deb.

External boundaries are traits with test doubles so transport, capture, activation, injection, and indication remain replaceable without changing the orchestrator.

## Python server

`server/` is one `uv`-managed project:

- `myna.core` - Server-side session contract and transports.
- `myna.server` - Server process, adapter loading, and model pool lifecycle.
- `myna.testbed` - Inference adapters, corpus handling, metrics, and harnesses.
- `myna.benchmarker` - Reproducible local and remote benchmark sweeps.

Model-specific dependencies stay behind optional extras and must not leak into `myna.core`.

## Core and packagings

Placement rule: code that knows how Myna is packaged goes in a packaging, never in the core. A snap is `*-snap/` (hooks, `snapcraft.yaml`, wrapper scripts) plus, inside a crate, an `adapters/snap/` module (Python: `snap_adapter.py`, JS: `snapAdapter.js`) that the core reaches through a neutral port: `PackageRuntime`, `Packaging`, `ProviderTrust`, the provider directories and `provider.env`. Native installs use `install/` and `make install` (`.kb/install.md`), and Debian packaging of Settings is `myna-config-deb/`. `dev/checks/boundary.py` enforces the boundary; its allowlist (`dev/checks/boundary-allowlist.txt`) names a reason per entry (a task or a compat category) and shrinks.

## Packaging

Each inference family has its own `*-snap/` directory packaging `myna-server`, engines, and model/runtime components. `myna-snap/` packages the client product. `text-snap/` and `translation-snap/` package `myna-text`, each model declared once by its manifest under `models/<component>/` or `client/myna-text/data/builtin/`.

## Release targets

Everything Myna builds is part of the product and ships for Ubuntu 27.04. Nothing is an experiment, and nothing is parked: no component is to be left out of a refactor, a wire format, Settings or CI. Charles (charles05@canonical.com) maintains every part.

| Artifact | What it gives | Status |
|---|---|---|
| `myna-snap` | Dictation, live captions, file transcription | shipped |
| `myna-config-deb` | Myna Settings | shipped |
| `extensions/myna-shell` | The GNOME Shell indicator | shipped |
| `whisper-snap`, `parakeet-snap`, `nemotron-snap`, `indicconformer-snap`, `funasr-snap` | Speech recognition | shipped |
| `diarization-snap` | Who is speaking | shipped |
| `piper-snap` | Reading aloud | shipped |
| `text-snap`, `translation-snap` | Text models and translation | shipped |

`shipped` is the commitment for 27.04, not the state of the store today. `fake-snap` is a test double and is never released.


# Important

- Keep Python `myna.core` and Rust `myna-core` as peer implementations; do not join their build graphs.
- Myna is AGPL-3.0-or-later, not GPL. `server/src/myna/testbed/parakeet.py` and `streaming/strategies.py` port AGPL code from Murmure and carry Kieirra's notice; preserve those notices and never relicense.
- Code, schema, and parity tests are authoritative for protocol details.
- Place durable subsystem knowledge beside that subsystem, not at the repo root.
- Merged `specs/NNN-*` directories are frozen design snapshots; do not maintain them as live docs.
- Never put task trackers, meeting notes, or implementation diaries in `.kb/`.
