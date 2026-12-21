# Preface

Running the tree's daemon, Settings and one backend on the host without building a snap, and the audit of where a snap is more than a wrapper around those binaries. Read before changing `dev/dev-up.sh`, a snap hook, a snap `environment:` or any `SNAP*` read in the code.

Read the top-level `.kb/agents.md` file before continuing below.


# Overview

A snap should be a wrapper around a raw core. `dev/dev-up.sh` is that core, run from the tree: `make dev-up` builds `myna-desktop` and `myna-config`, stops the installed snap daemon and starts the tree's as systemd user units (`myna-dev-daemon`, `myna-dev-config`), so they outlive the shell. `make dev-down` stops them and starts the snap daemon again. An edit to a running tree daemon takes the incremental build (about 6 s for the leaf crate, 11 s for `myna-core`) plus 0.3 s to take the bus name.

- Backends are the shares the snap daemon is connected to, read from the providers' own `/var/snap/<snap>/common/share/provider` (the snap's bind mount is only visible inside its namespace; the sockets are world-connectable). The daemon resolves them per press from a scratch dir of symlinks.
- `--backend ADAPTER [-- ARGS]` also runs `python -m myna.server` from `server/src` as unit `myna-dev-backend`, and then replaces the installed speech backends (text providers stay). `MYNA_DEV_PYTHON` names the interpreter: the host's `python3` already has `websockets` and `numpy`, enough for `fake`. A real adapter borrows an installed snap's venv, `MYNA_DEV_PYTHON=/snap/myna-whisper/current/bin/python3`, and still needs the flags that snap's `engines/*/server` passes (audit 1, 17, 18). It does not use `uv run` in `server/`: `server/.venv` is shared with the workshop (`python-venv-is-container-only`), and a private venv would reinstall every extra over a slow link.
- The tree daemon binds the snap's control socket path (`$XDG_RUNTIME_DIR/snap.myna/myna-desktop.sock`), so a shortcut bound to `/snap/bin/myna.toggle` reaches it unchanged.
- Settings use the snap's keyfile store (`~/snap/myna/common/.config/...`, passed to the tree daemon as `MYNA_CONFIG_DIR`; `myna_core::store`; the deb Settings finds it through `myna-control/src/adapters/snap/store.rs`) and the tree's schemas, copied with their XML into `$XDG_RUNTIME_DIR/myna-dev/schemas`.
- Without a systemd user manager (`dev/nested-session.sh`, `dev/gated-tests.sh`) the same script starts plain background processes and `down` kills them by pid. `make dev-up-smoke` uses that to dictate a clip through the tree daemon and backend into a GTK field on a private bus, PipeWire graph and IBus.


A raw install is the same core as units: `make install` ships socket-activated systemd user units for the daemon and every provider (`.kb/install.md`), and `install/live-check.sh` proves them in a user session without snapd.


# Important

- Never run `make dev-up` from an agent on Charles' live session: it stops his dictation daemon. Prove with `make dev-up-smoke` or on chug.
- While dev-up runs, do not switch backends or models in Settings: the host `myna-config` restarts `snap.myna.myna.service` (`client/myna-control/src/adapters/snap/system_configurator/switch_plan.rs` (`MYNA_USER_UNIT`)), which would start the snap daemon against the tree's bus name.
- Parity: a tree run and a snap run differ in the items below. A change to one side's column belongs in the other in the same commit.


# Architecture

Where the snaps are more than a wrapper.

"Needs" means a tree run must supply an equivalent; "differs" means behaviour differs and nothing supplies it; unmarked items are harmless.

## Hooks (state created at install, refresh and connect)

1. `*-snap/snap/hooks/install` (`whisper-snap/snap/hooks/install:21-30`, `parakeet-snap/snap/hooks/install:21-38`, `funasr-snap/snap/hooks/install:21-40`, `nemotron-snap/snap/hooks/install:21-29`, `indicconformer-snap/snap/hooks/install:21-29`): `modelctl set` seeds the socket path, `sleep-idle-seconds=300`, streaming (on for all but whisper) and parakeet/funasr's stream-arm, silence-cut, force-cut and partial-cadence knobs. Resolved 2026-12-20: the defaults are the server's profiles (`server/src/myna/server/profiles.py`), so a raw `myna-server` runs the family's streaming, idle and chunking defaults too. The hook keys stay as the user-visible `modelctl` surface; `test_profiles_alone_give_what_modelctl_defaults_give` pins them to the profiles. Parakeet's hook cadence 0.5 is shadowed by engine.yaml's 2.0 (the profile's value).
2. `whisper-snap/snap/hooks/install:32-44`, `whisper-snap/scripts/engine-select.sh:57-72`: engine by probe cascade (NPU, then CUDA 12, then CPU), model seeded with `snapctl set cache.active-model` (`engine-select.sh:29-35`). Needs. `myna-server --device auto` now runs the same cascade in Python (`server/src/myna/server/hardware.py`); the hooks still select the modelctl engine with the probe commands.
3. `parakeet-snap/snap/hooks/install:52-61`: CPU or nvidia-gpu after `cuda_probe 13.0`. Needs.
4. `*-snap/snap/hooks/post-refresh`: rewrites `ws.unix-socket`, backfills missing stream defaults, re-runs `use-engine --fix`. A long-lived install can carry stale keys a fresh tree run never has.
5. `whisper-snap/snap/hooks/connect-plug-hardware-observe:19-39`, `parakeet-snap/snap/hooks/connect-plug-hardware-observe:19-31`: re-selects the engine once `hardware-observe` connects.
6. `fake-snap/snap/hooks/configure:6-10`: validates `streaming` and `transcript`, restarts the server. The tree takes them as flags.

## Environment and wrappers

7. `myna-snap/snap/snapcraft.yaml:26-28`: `SPA_PLUGIN_DIR`, `PIPEWIRE_MODULE_DIR`, `PIPEWIRE_CONFIG_DIR` point at the staged libpipewire. The tree uses the host's PipeWire, a different version.
8. `myna-snap/pipewire/usr/share/pipewire/client.conf.d/10-myna-rt.conf` (staged at `snapcraft.yaml:450-451`): `module-rt` with `rtkit.enabled=false`. Differs: the host's client.conf decides the capture thread's priority.
9. `myna-snap/snap/snapcraft.yaml:35`: `GSETTINGS_SCHEMA_DIR` to the compiled schema in the snap. Needs: dev-up compiles the tree's.
10. `myna-snap/snap/snapcraft.yaml:78-81`: per-app `GSETTINGS_BACKEND=keyfile`, `XDG_CONFIG_HOME=$SNAP_USER_COMMON/.config`, `XDG_DATA_DIRS`. The tree has no snap default: it reads `$MYNA_CONFIG_DIR`, else `$XDG_CONFIG_HOME`, else `~/.config` (`client/myna-core/src/store.rs`), and dev-up sets `MYNA_CONFIG_DIR` to the snap's directory.
11. `myna-snap/snap/snapcraft.yaml:42`, `:59`: HUD `NO_AT_BRIDGE=1`, captions `GSK_RENDERER=cairo`.
12. `myna-snap/scripts/myna-daemon:47`, `:50-52`: passes `--provider-dir $SNAP_DATA/backend --watch-mounts` or `--socket` from `MYNA_BACKEND_SOCKET`, maps `MYNA_LANGUAGE`. Needs: dev-up passes its own `--provider-dir`; the opt-in `--watch-mounts` is the snap's alone.
13. `myna-snap/snap/snapcraft.yaml:81`, `:196`: `PIPEWIRE_RUNTIME_DIR=/run/user/$SNAP_UID` points the daemon and testbed at the session's PipeWire socket. Harmless raw.
14. `whisper-snap/scripts/server.sh:8-9`, `parakeet-snap/scripts/server.sh:8-9`: engine from `modelctl status`, then `modelctl run -- engines/$engine/server`, which exports the model and runtime environment. Needs.
15. `whisper-snap/engines/cpu/server:11-46`: compute type, batch policy flags (`--no-batch-condition-on-previous-text`, `--batch-vad-filter` from `MODEL_BATCH_*`), `--share-provider`, idle unload. Resolved 2026-12-20: compute type and batch policy are per-model profiles (`profiles.py`), no `MODEL_*` environment; the launchers only pass `modelctl` values.
16. `whisper-snap/engines/nvidia-gpu/server:34-46`, `parakeet-snap/engines/nvidia-gpu/server:29-46`: `--device cuda`, `--restart-if-late-device`, `--also-cpu`, `--cpu-model`. `whisper-snap/runtimes/faster-whisper-cuda/runtime.yaml:19` adds the component's cuBLAS to `LD_LIBRARY_PATH`. Needs for CUDA runs (`--device auto` picks CUDA and the CPU copy by itself; `--restart-if-late-device` stays the snap launchers' opt-in).
17. `whisper-snap/engines/amd-npu/server:11-18`, `server/src/myna/server/npu_probe.py:257-264`: `MODEL_DIR`, `AMD_NPU_RUNTIME`, `--npu-runtime` from components. Needs.
18. Resolved 2026-12-20: stream defaults 15 / 0.5 / 60 s and cadence 2.0 are the parakeet profile.
19. `piper-snap/snap/snapcraft.yaml:51-60`, `text-snap/snap/snapcraft.yaml:54`, `diarization-snap/snap/snapcraft.yaml:42`: `ORT_DYLIB_PATH`, `ESPEAK_DATA_PATH`, `PULSE_CLIENTCONFIG=/dev/null`, `XDG_RUNTIME_DIR=/tmp`. Needs the ORT and espeak paths; the last two are confinement workarounds. Resolved 2026-12-21 for non-snap installs: `make install` ships the pinned ONNX Runtime and the units set `ORT_DYLIB_PATH` (`.kb/install.md`).

## Paths and the content share

20. `myna-snap/snap/snapcraft.yaml:210-214`: the `backend` plug targets `$SNAP_DATA/backend`, bind mounts named `provider`, `provider-2`, ... Only visible inside the snap. Needs: dev-up reads the providers' directories.
21. `whisper-snap/snap/snapcraft.yaml:83-88` (same slot in every backend snap): the provider slot shares `$SNAP_COMMON/share/provider` as `write:`, which gives the consumer the AppArmor rule to `connect()`.
22. `server/src/myna/server/provider_env.py`, `server/src/myna/server/snap_adapter.py`, `client/myna-core/src/provider_env.rs`, `client/myna-{text,piper,diarization}/src/adapters/snap.rs`: `--share-provider` writes the neutral `provider.env` (`PROVIDER_ID`, `ROLE`, `UNIX_SOCKET`) with `--provider-id`, and needs no `SNAP_*`. Under a snap the python server also writes `SNAP_NAME`/`SNAP_INSTANCE_NAME` for released daemons (text, voice and diarization providers are unreleased and write none). Resolved 2026-12-20; dev-up writes the neutral file itself.
23. `client/myna-orchestrator/src/backend/share.rs`: resolves `<dir>/*/provider.env` for every `--provider-dir` (`MYNA_PROVIDER_DIRS`, else `$XDG_RUNTIME_DIR/myna/providers` and `/run/myna/providers`), reads `PROVIDER_ID` with `SNAP_NAME` as the legacy id (`backend/adapters/snap.rs`), refuses a socket outside the share. Owns all four roles; `myna-providers/src/diarization.rs` no longer parses. Resolved 2026-12-20.
24. `whisper-snap/snap/snapcraft.yaml:37`, `whisper-snap/runtimes/amd-npu-whisper/runtime.yaml:14`: `SNAP_COMPONENTS`; weights are components, `MODEL_DIR=$SNAP_COMPONENTS/<id>` (`whisper-snap/models/base/model.yaml:12`). Needs `--model <dir>`. Weights now have a snapless source: `dev/myna-models install <id>` installs the same sha256-verified component directory into `$XDG_DATA_HOME/myna/models/<id>` (registry: `server/src/myna/models/data/`), and every snap's `dev/download-models.sh` stages through it. Resolved 2026-12-21 for non-snap installs: the speech server resolves a model id, or the adapter's default, to the installed directory (`myna.server.installed_models`, `.kb/install.md`), so no `--model <dir>` is needed.
25. `translation-snap/snap/snapcraft.yaml:43`, `text-snap/snap/snapcraft.yaml:51`, `piper-snap/snap/snapcraft.yaml:49`, `diarization-snap/snap/snapcraft.yaml`: hardcode `$SNAP/catalog`, `$SNAP/models`, `$SNAP_COMPONENTS` in the command line. Resolved 2026-12-21 for non-snap installs: the units pass the installed catalog and `MYNA_MODELS` (`.kb/install.md`).

## Confinement-only code paths

26. `client/myna-orchestrator/src/backend/share.rs`: `is_mount_point` reads `/proc/self/mountinfo` only under `--watch-mounts` (the snap wrappers pass it); otherwise an empty directory is a provider yet to start. Resolved 2026-12-20.
27. `client/myna-platform-linux/src/inject/ibus/adapters/snap.rs`: the IBus address search also looks in `$SNAP_REAL_HOME/.config/ibus/bus`.
28. Fixed: the shortcut command is the daemon's D-Bus `Toggle` (`myna_core::packaging::TOGGLE_COMMAND`) under every packaging; `/snap/bin/<instance>.toggle` stays only a recognised legacy command. A shell that came from a snap still leaks `SNAP_*`, which `client/myna-desktop/src/adapters/snap.rs` reads as a snap identity: dev-up scrubs them in process mode.
29. Fixed: the `myna-desktop status` hint that a `/var/snap` share is invisible unconfined comes from `client/myna-orchestrator/src/backend/adapters/snap.rs` (`BackendSocket::unreachable_hint`). The trust in text and voice providers is a `myna_core::provider_trust::ProviderTrust` per packaging (`client/myna-desktop/src/adapters/mod.rs`): a snap takes its curated ids, every other packaging any provider in its provider directories.
30. `client/myna-desktop/src/bin/myna_desktop/daemon.rs`: `backend::lost` (snapd LP 2175592) runs only under `--watch-mounts`, so a tree daemon never retires; `RunEnd::Retired` exits non-zero so the unit restarts. Resolved 2026-12-20.
31. `client/myna-desktop/src/shortcut/control.rs:33-36`: control socket is `$XDG_RUNTIME_DIR/myna-desktop.sock`, inside the snap `.../snap.myna/`. dev-up passes the snap's path.
32. `client/myna-control/src/adapters/snap/system_configurator/switch_plan.rs` (`MYNA_USER_UNIT`), `:106`: `MYNA_USER_UNIT = "snap.myna.myna.service"`; host Settings switches backends with `snap connect` and a restart of that unit. Differs: it never controls a tree daemon. Resolved 2026-12-21 for a tree or deb run: with `--runtime native` (or a daemon that advertises `native`, or no daemon on a machine without snapd) Settings uses `NativeRuntime`, which restarts only the unit `MYNA_RESTART_UNIT` names and never touches `snap.myna.myna.service`.
33. Fixed: the caption window, like the HUD, is launched as the daemon's `Packaging` property says (`myna_core::packaging::Packaging::launch`; `MYNA_CAPTIONS_BINARY` overrides); a tree daemon is native, so `myna-captions` beside Settings or on `PATH`.
34. Fixed: Settings grants under the `portal_app_id` the daemon publishes (`client/myna-config/src/file_grant.rs`); an unconfined daemon, a tree run included, opens the file where it is (`client/myna-desktop/src/process/deliver.rs`).
    Proven confined (2026-12-21): the `packaging-identity` e2e suite on GNOME, Xubuntu and Plasma reads the snap daemon's `Packaging`, has the desktop start the HUD as `snap.myna.hud` and `myna.toggle` call the daemon over D-Bus; `file-output`, `transcribe` and `screens-captions` prove the portal grant and the caption window. The released v0.3.3 snap has no property, no `captions` app and no File output: the HUD and `myna.toggle` still work with it, the rest is unreleased.
35. `client/myna-control/src/adapters/snap/snapd_client/`: Settings always reasons about the snap install, never a tree backend. Resolved 2026-12-21: `adapters::selected()` follows the daemon's `Packaging` (a silent daemon is the snap only where snapd's socket or binaries exist), and the native repository and observer read the daemon's `Features` and `ModelEngines` and the provider directories, with no snapd call.
36. Resolved 2026-12-20: the cgroup memory-limit walk stops at its own scope only on `MYNA_CGROUP_OWN_SCOPE_ONLY` or under the snap adapter (`snap_adapter.own_scope_only`); a tree run walks the slices.
37. `server/src/myna/server/cli.py:485-494`, `server/src/myna/server/late_device.py`: `--restart-if-late-device` (snap-confine's device cgroup, LP 2178218). Harmless raw.

## Confinement

38. `myna-snap/snap/snapcraft.yaml:134-137`, `:161-162`, `:194-201`: plugs `pipewire`, `desktop`, `desktop-legacy` (IBus private socket), `network-bind` (seccomp `bind()` for the control socket), `backend`, `gsettings`, `home`. An unconfined tree run cannot show a missing plug or an AppArmor denial; `make spread-*` and the e2e suites are the only checks.
39. `whisper-snap/snap/snapcraft.yaml:47-74`: backend plugs `hardware-observe`, `opengl`, `accel`, `network-bind` ("seccomp gates listen() behind this, even for Unix sockets"). Same blind spot.
40. `myna-snap/snap/snapcraft.yaml:132`: `refresh-mode: restart`; a tree daemon needs a manual `make dev-up` after a backend refresh.
41. `myna-snap/snap/snapcraft.yaml:98-119`: the daemon starts at `default.target`, before the compositor, PipeWire and IBus, and relies on exit and restart when the bus dies. A tree run assumes the session is up.
42. `client/.kb/audio-capture.md:27`: the realtime portal cannot map a confined pid on noble; the tree is not confined, so its capture thread can get a priority the snap never gets.
43. Fixed: `myna.config`, `myna.status` and `myna.toggle` are `myna config|status|toggle` (`client/myna-cli`, thin scripts in `myna-snap/scripts/`). The same binary run unconfined against `make dev-up` reads the same keyfile store and talks to the tree daemon over D-Bus. The snap `toggle` app now reaches the daemon over D-Bus (plug `desktop`) rather than the control socket; the socket stays for shortcuts and `myna-desktop --toggle`.
