# Preface

Running the tree's daemon, Settings and one backend on the host without building a snap, and the audit of where a snap is more than a wrapper around those binaries. Read before changing `dev/dev-up.sh`, a snap hook, a snap `environment:` or any `SNAP*` read in the code (the latter only compiles in `adapters/snap/`).

Read the top-level `.kb/agents.md` file before continuing below.


# Overview

A snap is a thin wrapper around a raw core. `dev/dev-up.sh` is that core, run from the tree: `make dev-up` builds `myna-desktop` and `myna-config`, stops the installed snap daemon and starts the tree's as systemd user units (`myna-dev-daemon`, `myna-dev-config`), so they outlive the shell. `make dev-down` stops them and starts the snap daemon again. An edit to a running tree daemon takes the incremental build (about 6 s for the leaf crate, 11 s for `myna-core`) plus 0.3 s to take the bus name.

- Backends are the shares the snap daemon is connected to, read from the providers' own `/var/snap/<snap>/common/share/provider` (the snap's bind mount is only visible inside its namespace; the sockets are world-connectable). The daemon resolves them per press from a scratch dir of symlinks.
- `--backend ADAPTER [-- ARGS]` also runs `python -m myna.server` from `server/src` as unit `myna-dev-backend`, and then replaces the installed speech backends (text providers stay). `MYNA_DEV_PYTHON` names the interpreter: the host's `python3` already has `websockets` and `numpy`, enough for `fake`. A real adapter borrows an installed snap's venv, `MYNA_DEV_PYTHON=/snap/myna-whisper/current/bin/python3`, and still needs the flags that snap's `engines/*/server` passes. It does not use `uv run` in `server/`: `server/.venv` is shared with the workshop (`python-venv-is-container-only`), and a private venv would reinstall every extra over a slow link.
- The tree daemon binds the snap's control socket path (`$XDG_RUNTIME_DIR/snap.myna/myna-desktop.sock`), so a shortcut bound to `/snap/bin/myna.toggle` reaches it unchanged.
- Settings use the snap's keyfile store (`~/snap/myna/common/.config/...`, passed to the tree daemon as `MYNA_CONFIG_DIR`; `myna_core::store`; the deb Settings finds it through `myna-control/src/adapters/snap/store.rs`) and the tree's schemas, copied with their XML into `$XDG_RUNTIME_DIR/myna-dev/schemas`.
- Without a systemd user manager (`dev/nested-session.sh`, `dev/gated-tests.sh`) the same script starts plain background processes and `down` kills them by pid. `make dev-up-smoke` uses that to dictate a clip through the tree daemon and backend into a GTK field on a private bus, PipeWire graph and IBus.


A raw install is the same core as units: `make install` ships socket-activated systemd user units for the daemon and every provider (`.kb/install.md`), and `install/live-check.sh` proves them in a user session without snapd.


# Important

- Never run `make dev-up` from an agent on Charles' live session: it stops his dictation daemon. Prove with `make dev-up-smoke` or on chug.
- While dev-up runs, do not switch backends or models in Settings: the host `myna-config` restarts `snap.myna.myna.service` (`client/myna-control/src/adapters/snap/system_configurator/switch_plan.rs` (`MYNA_USER_UNIT`)), which would start the snap daemon against the tree's bus name.
- Parity: a tree run and a snap run differ only in the confinement items below.


# Architecture

What differs between a tree or `make install` run and a snap is confinement and nothing else. Everything the snap needs beyond the raw binaries (hooks that seed `modelctl` keys, engine selection by probe cascade, `snapcraft.yaml` environments, component paths, the provider share, `Packaging` detection, the `SnapRuntime`) is a wrapper that lives in `*-snap/` or an `adapters/snap/` module, and `dev/checks/boundary.py` (`make check`) keeps the core from learning about it. The raw core has the same behaviour through neutral inputs: the server's profiles and `--device auto`, `MYNA_CONFIG_DIR`/`XDG_CONFIG_HOME`, `provider.env` with `PROVIDER_ID`, `dev/myna-models`, `NativeRuntime` (`.kb/packaging-agnostic-core.md`, `.kb/install.md`).

"Differs" means a tree run behaves differently and nothing supplies it; unmarked items are harmless. A change to one side belongs in the other in the same commit.

## Confinement

1. `myna-snap/snap/snapcraft.yaml`, the `plugs:` of each app: `pipewire`, `desktop`, `notifications`, `desktop-legacy` (IBus private socket), `network-bind` (seccomp `bind()` for the control socket), `backend`, `gsettings`, `home`. An unconfined tree run cannot show a missing plug or an AppArmor denial; `make spread-*` and the e2e suites are the only checks.
2. `whisper-snap/snap/snapcraft.yaml`, the backend apps' `plugs:`: `hardware-observe`, `opengl`, `accel`, `network-bind` ("seccomp gates listen() behind this, even for Unix sockets"). Same blind spot.
3. `myna-snap/snap/snapcraft.yaml`, the top-level `environment:`: `SPA_PLUGIN_DIR`, `PIPEWIRE_MODULE_DIR`, `PIPEWIRE_CONFIG_DIR` point at the staged libpipewire, and `myna-snap/pipewire/usr/share/pipewire/client.conf.d/10-myna-rt.conf` sets `module-rt` with `rtkit.enabled=false`. Differs: the tree uses the host's PipeWire and its client.conf decides the capture thread's priority. `client/.kb/audio-capture.md:27`: the realtime portal cannot map a confined pid on noble, so a tree run can get a priority the snap never gets.
4. `myna-snap/snap/snapcraft.yaml` and `piper-snap/snap/snapcraft.yaml`, in their apps' `environment:`: `NO_AT_BRIDGE=1`, `GSK_RENDERER=cairo`, `PIPEWIRE_RUNTIME_DIR=/run/user/$SNAP_UID`, `PULSE_CLIENTCONFIG=/dev/null`, `XDG_RUNTIME_DIR=/tmp`: workarounds for what the sandbox hides. Harmless raw.
5. `myna-snap/snap/snapcraft.yaml`, the top-level `plugs:`: the `backend` plug targets `$SNAP_DATA/backend`, bind mounts named `provider`, `provider-2`, ..., visible only inside the snap; the slot shares `$SNAP_COMMON/share/provider` as `write:` for the AppArmor `connect()` rule (the `provider` slot of `whisper-snap/snap/snapcraft.yaml`, same in every backend snap). dev-up reads the providers' own `/var/snap/<snap>/common/share/provider` instead.
6. `client/myna-orchestrator/src/backend/share.rs`: `is_mount_point` reads `/proc/self/mountinfo` only under `--watch-mounts` (the snap wrappers pass it); otherwise an empty directory is a provider yet to start. `client/myna-desktop/src/bin/myna_desktop/daemon.rs`: `backend::lost` (snapd LP 2175592) also runs only under `--watch-mounts`, so a tree daemon never retires.
7. `client/myna-platform-linux/src/inject/ibus/adapters/snap.rs`: the IBus address search also looks in `$SNAP_REAL_HOME/.config/ibus/bus`.
8. `client/myna-desktop/src/adapters/snap.rs`: a shell that came from a snap leaks `SNAP_*`, which the adapter reads as a snap identity; dev-up scrubs them in process mode. The `myna-desktop status` hint that a `/var/snap` share is invisible unconfined comes from `client/myna-orchestrator/src/backend/adapters/snap.rs` (`BackendSocket::unreachable_hint`).
9. `client/myna-desktop/src/shortcut/control.rs` (`default_socket_path`): the control socket is `$XDG_RUNTIME_DIR/myna-desktop.sock`, inside the snap `.../snap.myna/`; dev-up passes the snap's path so a shortcut still bound to the legacy `/snap/bin/myna.toggle` reaches the tree daemon.
10. `server/src/myna/server/cli.py`, `server/src/myna/server/late_device.py`: `--restart-if-late-device` (snap-confine's device cgroup, LP 2178218). `server/src/myna/server/snap_adapter.py` (`own_scope_only`): the cgroup memory-limit walk stops at the snap's own scope. Harmless raw.
11. `myna-snap/snap/snapcraft.yaml`, the daemon app's `refresh-mode: restart`; a tree daemon needs a manual `make dev-up` after a backend refresh.
12. `myna-snap/snap/snapcraft.yaml`, the daemon app: it starts at `default.target`, before the compositor, PipeWire and IBus, and relies on exit and restart when the bus dies. A tree run assumes the session is up.
13. Proven confined (2026-12-21): the `packaging-identity` e2e suite on GNOME, Xubuntu and Plasma reads the snap daemon's `Packaging`, has the desktop start the HUD as `snap.myna.hud` and `myna.toggle` call the daemon over D-Bus; `file-output`, `transcribe` and `screens-captions` prove the portal grant and the caption window. The released v0.3.3 snap has no property, no `captions` app and no File output: the HUD and `myna.toggle` still work with it, the rest is unreleased.
