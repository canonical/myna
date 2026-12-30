# Preface

The packaging-neutral install: what `make install` puts where, the systemd user units it ships and how a client reaching a provider's socket starts the provider. Read before changing `install/`, a unit, the Makefile's install targets or anything a non-snap packaging (Deb, Nix, source, the snapless e2e lane) consumes.

Read the top-level `.kb/agents.md` file before continuing below.


# Overview

`make install PREFIX=/usr/local DESTDIR=...` runs `install/install.sh install`, the only install path for every packaging that is not a snap. It records each path in `$PREFIX/share/myna/install-manifest`; `make uninstall` reads that and removes exactly it. `SKIP_BUILD=1` installs the binaries already in `$CARGO_TARGET_DIR/release`; `FAMILIES="..."` picks the Python environments (`fake`, the scripted test double, is opt-in); `install/install.sh install PART...` installs only some of `binaries units schemas desktop extension onnxruntime text venvs`.

- Binaries: `myna`, `myna-desktop`, `myna-hud`, `myna-captions`, `myna-config`, `myna-text`, `myna-piper`, `myna-diarization` in `bin/`; `myna-hud-host` in `libexec/myna-config/`. `myna-models` is installed by the `models` part (below).
- `share/glib-2.0/schemas`: the XML and, unless `COMPILE_SCHEMAS=0`, `gschemas.compiled` beside it.
- `lib/systemd/user`: the units below. Desktop files, icons, translations and AppStream metadata come from `client/myna-config/build/install-translations.sh`; the HUD host's autostart entry goes to `$SYSCONFDIR/xdg/autostart` (`/etc`).
- `share/gnome-shell/extensions/<uuid>`: the Shell extension, staged by `dev/stage-extension.sh` with `dev/version.sh`'s version.
- `lib/myna/<family>`: one venv per speech family from `server/uv.lock` (`uv sync --extra <family>`, no entry-point scripts, so a DESTDIR install stays relocatable). `lib/myna/libonnxruntime.so`: the wheel's library the lock pins, which the Rust providers load through `ORT_DYLIB_PATH`.
- `share/myna/text/{catalog,models}`: the text provider's manifests and built-in models.
- `lib/myna/python/myna/models` and `bin/myna-models`: the fetcher, Python standard library only (a Rust one would need an HTTP stack and a `deny.toml` exception, and the daemon crates stay offline). The launcher runs it with the system `python3`; the registry data sits beside the code.
- Models are not installed by `make install`. `myna-models install ID` fetches one into `$XDG_DATA_HOME/myna/models/<id>` (`--prefix P` writes `P/share/myna/models`, for a packaging). Every provider reads both: the units pass `MYNA_MODELS` (`%h/.local/share/myna/models`, then `PREFIX/share/myna/models` for the speech server, which takes a colon-separated list; a drop-in overrides it) or name both directories (`myna-piper --voices`, `myna-text --models`, `myna-diarization --model`, the first that exists wins). The speech server resolves `--model` or the config's `model` through `myna.server.installed_models`: a bare id such as `base` names `model-base-ct2`, no model names the adapter's default, and a path passes through. With no model installed it never downloads: it logs the `myna-models install` command to run, closes the connections queued on its socket (left queued, systemd would restart it per connection until the start limit took the socket down) and exits 78, which the unit does not restart; the next connection after the install starts it again.


# Architecture

## Units

`myna-desktop.service` runs from `default.target` with `Restart=on-failure`, as the snap daemon does, and finds providers per press. Each provider is a pair: `<id>.socket` listens on `$XDG_RUNTIME_DIR/myna/providers/<id>/<name>.sock`, `<id>.service` is started by the first connection. Ids and sockets: `myna-text` `text.sock`, `myna-piper` `voice.sock`, `myna-diarization` `diarization.sock`, and `myna-server@<family>.socket` with id `myna-<family>` `speech.sock`.

- No supervisor process: systemd restarts failures and the socket outlives the service, so a restart or a crash loses no connection.
- The socket unit publishes the neutral `provider.env` (`libexec/myna/myna-provider-env`) when it starts and withdraws it with the socket, because nothing runs yet when a client first looks. The provider rewrites the same three keys once it does, and `RemoveOnStop=yes` takes the socket file away.
- The speech server runs with `--idle-action exit`: it exits after its profile's idle time and the next connection starts it. A socket handed in by systemd must outlive the server (`transport_ws.serve_unix`; Python 3.13 unlinks it otherwise).
- The Rust providers adopt the socket through `myna_core::socket`, which clears `LISTEN_*`; they must call it before any thread starts (`myna-diarization` builds its runtime afterwards for this reason).
- Units name no snap path and no `SNAP*`. `dev/test_install.py` pins that, that every command is an installed file, that each service serves the socket its unit listens on, and that systemd accepts the units.

## System packages

The one list a packaging reads: the Debian names of what a machine needs besides what `make install` puts down, and of what `make install-build` needs to build it. `install/install.sh` warns, naming the package, when a run-time one is absent or an installed binary has a library that does not resolve, and fails before writing anything when an install-time tool is. `dev/test_install.py` pins this list against `e2e-tests/native/guest-install.sh`, the myna-config deb's Depends and the workshop's `setup-base`.

Run time:

- `gstreamer1.0-tools` - `gst-launch-1.0` and `gst-inspect-1.0`, which `myna transcribe` runs.
- `gstreamer1.0-plugins-base-apps` - `gst-discoverer-1.0`, which `myna transcribe` runs. It is not in `-tools`.
- `gstreamer1.0-plugins-base` - the decoders of that pipeline.
- `gstreamer1.0-plugins-good` - the container and wav demuxers of that pipeline.
- `espeak-ng` - `myna-piper` phonemizes through it.
- `libgtk4-layer-shell0` - `myna-hud` links it (resolute and later; noble's archive lacks it).

Install time:

- `gettext` - `msgfmt` compiles the translations (the `desktop` part).
- `libglib2.0-bin` - `glib-compile-schemas` (the `schemas` part, unless `COMPILE_SCHEMAS=0`).
- `uv` - builds the Python environments (the `venvs` part).

Build time (`make install-build`; Rust 1.89 or newer from rustup or the distribution comes besides these):

- `build-essential` - the C toolchain the `-sys` crates and the fcitx5 addon compile with.
- `pkg-config` - how the build finds every library below.
- `cmake` - builds the fcitx5 addon.
- `libclang-dev` - bindgen for the PipeWire bindings.
- `libpipewire-0.3-dev` - capture.
- `libglib2.0-dev` - GLib and GIO.
- `libglib2.0-dev-bin` - `glib-compile-resources` and `glib-compile-schemas`.
- `libgtk-4-dev` - Settings, the HUD and the caption window.
- `libadwaita-1-dev` - the same, for libadwaita.
- `libsoup-3.0-dev` - Settings' HTTP client.
- `blueprint-compiler` - compiles the `.blp` interface files.
- `libepoxy-dev` - GTK's GL loader, which the HUD's renderer links.
- `libegl-dev` - EGL headers for the HUD.
- `libgl1-mesa-dev` - GL headers for the HUD.
- `libfcitx5core-dev` - the fcitx5 addon.
- `fcitx5-modules-dev` - the fcitx5 addon.
- `libgtk4-layer-shell-dev` - the HUD's layer-shell host (resolute and later; noble's archive lacks it).

The myna-config deb carries Settings only, not these programs: its Depends names the gstreamer packages Settings itself runs and none of the others.

## Proof

`install/live-check.sh` runs inside a user session against an install: sockets up, providers stopped, a connection starts each, the daemon takes its bus name, `daemon-reload` and a restart keep the socket file, an idle speech server exits and returns, and everything stops clean. Prove it on a throwaway clone of a provisioned e2e snapshot with snapd masked (`~/AGENTS.md` VM rules).

The snapless lane (`e2e-tests/native/`, `.github/workflows/native.yml`, per merge candidate) is the end-to-end proof: a copy of the E2E images' `rig` snapshot with snapd purged, this install, `myna-models install` from a blob cache and the `myna` CLI, the daemon dictating through IBus and the HUD, on GNOME, Xubuntu and Kubuntu (`e2e-tests/AGENTS.md`, "The native lane"). What it had to add to a stock desktop image is the list under "System packages", which the packages must depend on.

## Not covered

A user unit directory outside systemd's search path (a `PREFIX` other than `/usr` or `/usr/local`) needs `systemctl --user link`. GPU libraries and the NPU runtime are not installed. Settings reaches a native install through `NativeRuntime`, behind the `PackageRuntime` port (`.kb/packaging-agnostic-core.md`).
