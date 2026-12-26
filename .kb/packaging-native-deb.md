# Preface

The native Debian packages: the whole Myna stack as debs for a machine with no snapd, built from `myna-native-deb/`. Read it before touching that directory, `install/install.sh`'s `BINARIES` or the `native` job of `deb.yml`. The snap-companion `myna-config` deb is `myna-config-deb/AGENTS.md`; the snap-free install it shares its layout with is `.kb/install.md`.

Read the top-level `.kb/agents.md` file before continuing below.


# Overview

`myna-native-deb/` is a second source package, `myna`, beside `myna-config`. Both build from the same tree. The native one runs `install/install.sh install binaries units text models` into `debian/tmp` (so the packages and `make install` cannot drift) and `dh_install` splits the result:

- `myna-daemon` - `myna-desktop`, `myna-hud`, `myna-captions`, `myna-desktop.service`. Depends `myna-config`.
- `myna-cli` - `myna`, with the gstreamer packages `myna transcribe` runs.
- `myna-text`, `myna-piper`, `myna-diarization` - a provider each, with its socket and service units.
- `myna-common` - `libexec/myna/myna-provider-env`, which every provider's socket unit runs.
- `myna-server` - the Python speech server on the system's python3 (`myna-server@FAMILY.service` runs `/usr/bin/python3 -m myna.server`), and `myna-server-onnx` - the families whose only runtime is ONNX Runtime (Parakeet, Nemotron, IndicConformer), depending on `python3-onnxruntime`.
- `myna-models` - the model fetcher. Models are a download step (`myna-models install ID`, sha256-pinned), never packages.
- `myna` - the metapackage: everything above plus `myna-config`.

# Important

- No file of `myna-config` is shipped here (schema, desktop entry, Shell extension, hud-host, polkit action, fcitx5 addon, the `myna-config` binary): `install.sh` leaves `myna-config` out through `BINARIES`, so the two source packages never conflict and need no Breaks/Replaces. `myna-config` only Recommends snapd; Settings picks its runtime from the daemon's own packaging, else from snapd being present.
- Families whose runtime the archive lacks stay on `install.sh venvs`: Whisper (ctranslate2, faster-whisper), FunASR (funasr-onnx, kaldi-native-fbank, librosa; Python 3.12 only), the AMD NPU family. No wheels are vendored into debs.
- The ONNX Runtime is the archive's `libonnxruntime1.23`, reached through the `usr/lib/myna/libonnxruntime.so` symlink. The snaps pin 1.27; the archive carries 1.23.
- Lintian is clean and stays clean: fix a tag, do not override it. The only overrides are the prebuilt Windows test fixtures of the vendored `libloading`.
- `build-source.sh` reads `git archive HEAD`: commit before staging. The vendored crates' `Cargo.toml.orig` and autotools files must survive `dh_clean` (cargo checksums them), which `debian/rules` takes care of.

# Architecture

Build locally: `SERIES=resolute make build-deb-native SBUILD_ARGS="--chroot-mode=unshare --no-clean-source --profiles=nocheck --run-lintian"` (on chug, under `flock -s ~/perf-gate.lock`), then read the `.build` log: sbuild exits 0 whatever lintian says; the verdict is the `Lintian:` line and the `E:`/`W:` lines.

`deb.yml`'s `native` job builds and lintians resolute (amd64, arm64), stonking and tenacious (amd64); all gate (green on run 51971636425). noble cannot build it: libadwaita 1.5 (needs 1.6), no `libgtk4-layer-shell-dev`, cargo 1.75 (needs 1.85).

Proof: `e2e-tests/native/run.sh --release resolute --debs DIR debs-stack` installs the debs with apt into a snapd-free copy of the `rig` snapshot and drives dictation, the CLI, a text step and the HUD (`debs-stack`), a recorded clip through Parakeet on the archive's ONNX Runtime (`debs-parakeet`), and Myna Settings as `myna-config` ships it in NativeRuntime: model choice that the daemon follows, Diagnostics, Model Settings, no call to snapd (`debs-settings`, `settings.sh` with the packaged family). `--desktop xubuntu|kde` picks another rig.
