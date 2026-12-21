# Preface

Read when changing persisted client preferences, streaming mode, or live settings reload.

Read the top-level `.kb/agents.md` file before continuing below.


# Overview

Client settings use GSettings schema `com.canonical.Myna.Dictation` with the keyfile backend. Packaged and unpackaged clients share the same schema and storage shape.


# Architecture

The store is the keyfile at `$MYNA_CONFIG_DIR`, else `$XDG_CONFIG_HOME`, else `~/.config`, plus `glib-2.0/settings/keyfile` (`myna_core::store`; `history.jsonl` and `history-audio/` sit beside it). Nothing in `myna-core` or `myna-settings` knows about snaps: the snap sets `XDG_CONFIG_HOME=$SNAP_USER_COMMON/.config` per app, and the deb Settings finds the paired snap daemon's store in `myna-control/src/adapters/snap/store.rs`. Unpackaged dev needs `make install-schema`. `myna_core::Settings` is the shared access layer. Missing schema keys (when a binary is newer than the installed schema) return `None` from `Store` and fall back to `Settings::default()` rather than aborting GLib.

## Streaming mode

`streaming-mode` has two values (`streaming`, `batch`) and no `auto`. It is a client presentation preference, not wire negotiation (a batch client can accumulate deltas from a streaming backend).

`myna_core::effective_mode` is the single resolver (used by daemon, `myna testbed`, and Settings): user value wins (even if equal to schema default); otherwise backend `Capabilities.streaming` decides; if unknown, schema default `streaming` applies. `Settings::streaming_mode` returns `Option` (retired values like `auto` read as unset); `myna.config reset streaming-mode` hands control back to the backend.

- **Daemon** - Queries `capabilities.query` at every press (bounded by `CAPABILITIES_TIMEOUT`) because backend swaps or engine config can change it; logs and reports source (`flag`, `settings`, `backend`, `built-in`).
- **Settings** - Has no backend socket, so it passes `myna_core::streams_by_default(snap)` (the install-hook default: `true` for Parakeet, FunASR, IndicConformer, Nemotron; `false` for Whisper and unknown snaps). Re-resolves on backend switch and writes only when the user changes the drop-down.

## Other live keys

- `silence-timeout` (`u`, default 30, 0 = off) - Toggle-mode idle limit; read live at every stats tick.
- `sounds` (`b`, default `true`) and `sound-set` (enum `myna` | `tine` [default] | `hum` | `marimba` | `drop` | `radio` | `koto`) - Read live at each cue; invalid enum values fall back to default.
- `vocabulary` (`as`, default `[]`) - User word list (#1). Stored raw; callers normalize via `myna_core::normalize_keywords` (trim, drop empty, dedupe, cap at server limits) so drifted settings never break dictation. Edited in Settings via `list_editor_ui.rs` (which rejects invalid entries up front). Sent on IE115 only when the backend greeting advertises `keywords`.
- Myna Settings generic rows support `i`, `u`, `b`, `s` (and enums), and `as` (`client/myna-control/src/adapters/client_settings.rs`); other types are omitted until supported.


# Important

- Apply live-reloadable settings without restart; activation and hotkey changes require rebinding and must report that limitation.
- Use CLI overrides for debugging without mutating persisted preferences.
