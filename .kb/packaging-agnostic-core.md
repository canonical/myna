# Preface

The settled decisions behind separating Myna's packaging-agnostic core from its packagings (Snap today; Deb, Nix and Flatpak later). Read before moving code into or out of `*-snap/` or an `adapters/snap/` module, adding a `SNAP*` read, or touching the `myna` CLI, provider discovery, the settings store path or model acquisition.

Read the top-level `.kb/agents.md` file before continuing below.


# Overview

A snap should be a thin wrapper around a core that runs identically from `make install` with no snapd. The core is proven two ways: a `myna` CLI that drives every major feature by composing the core crates in-process, and an e2e lane on snapd-free VMs. Decided by Charles on 2026-12-20. Deferred: the Flatpak sandbox stance, single-sandbox provider supervision, and the AGPL-3.0-or-later boundary for C consumers (GNOME Settings panel, KCM, `libmyna`).


# Important

- **Boundary.** Snap knowledge (`SNAP*`, `/snap/`, `/var/snap`, `/run/snapd.socket`, `modelctl`, `snap run`) lives only in `*-snap/` and per-crate `adapters/snap/` modules. A static gate in `make check` enforces this on code (Rust, Python, JS); comments, docs and the adapters' own tests are exempt.
- **Offline.** The daemon and every provider stay offline; `client/deny.toml` is not relaxed. Weights come from one sha256-pinned registry: snaps stage them as components, and elsewhere a separate `myna-models` fetcher installs them into `$XDG_DATA_HOME/myna/models`. Settings and providers never download.
- **Compat.** Released contracts (GSettings keys, `history.jsonl`, D-Bus JSON properties, `provider.env` as of the last `vX.Y.Z` tag) keep reading through serde aliases and legacy readers. No migration code; it would break under deb/snap version skew and `snap revert`. Unreleased features get no compat.
- **Stability.** Public contracts are the CLI's versioned `--json` output and the provider wire protocols. Rust crates are internal (no SemVer, not published). D-Bus is internal until a control API is designed.


# Architecture

- **Proving consumer.** The `myna` CLI links the core crates and runs capture, providers and processing graphs itself (`transcribe`, `process`, `dictate`, `captions`, `speak`); only daemon-bound operations (`status`, `toggle`) use D-Bus. A crate is extracted from an app crate when the CLI or Settings consumes it, not ahead of need.
- **Topology.** Without snapd, the daemon and providers run as packaging-neutral systemd user units. Providers are socket-activated, so a CLI connecting to a provider's socket starts it. Providers publish a neutral descriptor (`PROVIDER_ID`, `ROLE`, `UNIX_SOCKET`) under `$XDG_RUNTIME_DIR/myna/providers/`.
- **Install layout.** One `make install PREFIX=... DESTDIR=...` target installs binaries, schemas, units, the Shell extension and per-family Python venvs under `PREFIX/lib/myna/`. Every non-snap packaging and the snapless e2e lane use it; there is no second install path.
- **Runtime port.** Settings reaches packaging operations (install, remove, connect, restart, backend config) through a capability-declaring `PackageRuntime` port with `SnapRuntime` and `NativeRuntime` adapters; UI surfaces are gated on the declared capabilities.
- **Proof.** The snapless e2e lane (snapd purged, installed from `make install`, models from `myna-models`) runs on GNOME, Xubuntu and Kubuntu for every merge candidate, beside the unchanged snap lanes.
- **Daemon identity.** The daemon publishes how it is packaged as the `Packaging` JSON property of `com.canonical.Myna.Dictation` (`myna_core::packaging`: kind snap|flatpak|native, `portal_app_id` when confined, and the commands that run the HUD and the caption window in its own packaging). Detection lives in `myna-desktop/src/adapters/{snap,flatpak}.rs`. The shell extension (`resolve.js`), `myna-hud-host`, Settings' captions launcher and `file_grant.rs` read it instead of probing the machine; a daemon that lacks the property is a release older than it, read as the snap (`myna-control/src/adapters/snap/daemon.rs`, `extensions/myna-shell/snapAdapter.js`). A snap daemon's HUD always runs under `snap run` and a native daemon's never does, so a stray system binary cannot shadow a snap and a `snap` binary cannot hijack a native install.
