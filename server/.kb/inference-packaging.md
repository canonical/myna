# Preface

Read when adding or changing an inference snap, model/runtime component, engine manifest, hook, or confinement interface.

Read the top-level `.kb/agents.md` file before continuing below.


# Overview

Everything here is the snap wrapper around a core that runs without snapd: `myna-server` takes its model, device and provider id from flags, `server/src/myna/server/profiles.py` and the installed models (`myna.server.installed_models`), and writes the neutral `provider.env`. The only module of the server that reads `SNAP*` is `server/src/myna/server/snap_adapter.py`; `dev/checks/boundary.py` (`make check`) keeps the rest of `server/` free of them. Hooks, launchers and plugs below are the wrapper and belong in `*-snap/`.


# Architecture

Each model family is a strictly confined snap packaging `myna-server`, a Unix-socket WebSocket service on the `provider` content slot (content id `inference-provider`), and model/runtime snap components. Servers have no microphone access. Because other Canonical inference snaps (e.g. `gemma4`) share `inference-provider`, Myna Settings identifies speech models by the snap names of the speech model catalog (each snap's `speech.json`, `client/.kb/model-recommendation.md`) or a `task: speech-to-text` slot attribute (only the unpublished fake snap carries `task`; the store rejects unknown slot attributes).

All inference snaps share the `modelctl` control vocabulary and engine/runtime/model manifest layout. Upstream source of truth: https://github.com/canonical/inference-snaps-cli


# Important

- Keep the `modelctl` release aligned across inference snaps.
- Declare `capabilities: [realtime-transcription]` in every model manifest. Set `format` only for modelctl-supported formats (`CTranslate2` for faster-whisper); leave unset for ONNX, `.nemo`, and safetensors.
- Expose `$SNAP_COMMON/share/provider` with `write` (not `read`): named-socket `connect()` over a bind mount requires rw AppArmor rules.
- `myna-server --share-provider` is the sole writer of `provider.env` (`PROVIDER_ID`, `ROLE`, `UNIX_SOCKET`, plus `SNAP_NAME` and `SNAP_INSTANCE_NAME` in a snap). Never pass `modelctl run --share-provider`: beta.15+ writes `UNIX_SOCKET` there too, but before `exec`, so the file goes stale if the server dies, and myna-server's own write at bind time is the one that tracks the live socket.
- Plug `network-bind` for Unix-socket `listen()`; never add `network` for runtime downloads.
- Plug `hardware-observe` only on apps/hooks that run hardware discovery; plug `system-observe` only on servers reading PSI (`/proc/pressure/memory`, currently Parakeet).
- **Offline/sideload hooks** - The CPU fallback must not require the store: Whisper's CPU default (`base`) cannot be fetched offline/sideloaded, and a failing hook undoes the install, refresh or connection. Whisper's install, post-refresh and connect-plug-hardware-observe hooks share one selection in `scripts/engine-select.sh` (staged as `$SNAP/bin/engine-select.sh`, sourced) that reads `engines/` and `models/` directly. Every engine selection, GPU included, first seeds `cache.active-model` with an installed model of that engine (the active one, else its default, else the first installed), as modelctl would otherwise select the default whether or not its component is there.
- **Multi-engine re-selection** - Add a `connect-plug-hardware-observe` hook so sideloads or delayed store grants re-score engines once connected. Skip when no engine is active (auto-connect precedes install) and never exit non-zero (which undoes the connection).
- Declare `namespace: myna` on the `myna` server of every `runtimes/*/runtime.yaml`. Since modelctl v2.0.0-beta.15 a ws+unix entrypoint is `<shared provider dir>/<namespace>.sock` (`server.sock` without one) and `ws.unix-socket` is ignored, so the namespace is what makes `modelctl status` report `$SNAP_COMMON/share/provider/myna.sock`, the socket the launchers bind (`--socket "$SNAP_COMMON/share/provider/myna.sock"`, no `modelctl get`). Hooks set no socket key; never revive `ws.unix-socket` or `socket.path`.
- Keep `snap/hooks/` to actual snap hooks. Every engine directory needs its server entry point and `engine.yaml`. Keep `streaming` configurable; never hardcode `--streaming` in launchers.
- Validate packaging with `server/tests/test_snap_packaging.py`, `make lint-snaps`, and the spread adapter smoke test (sideload connections, streaming propagation).
- One onnxruntime per snap. myna-whisper keeps it in the base venv for faster-whisper's Silero VAD, which the amd-npu adapter runs on every session; the venv's prune gate loads the VAD model. A component copy reached only one engine and left amd-npu failing its first dictation (`test_every_silero_engine_shares_one_onnxruntime`).

## GPU engines

- Ship the GPU stack as a runtime component with its own `site-packages`, invoked with base `python3` so CPU packages stay off `sys.path`; plug `opengl` on the daemon for device nodes and host `libcuda.so.1`.
- An ONNX Runtime CUDA session that fails to load falls back to CPU silently: always verify `session.get_providers()` (`get_available_providers()` only reflects build options).
- Pin `nvidia-*` wheels explicitly beside `onnxruntime-gpu` (1.27's `[cuda,cudnn]` extras point to empty `-cu13` placeholders on PyPI).
- Keep ONNX Runtime's CUDA arena at default power-of-two growth (`kSameAsRequested` fragments on variable streaming lengths and exhausts 12 GB in <30 s).
- Match GPU engines on `compute-capability` (lowest SASS in loaded `.so` `.nv_fatbin`: CUDA 13 starts at 7.5; matching `vendor-id` alone breaks Pascal at `cublasCreate`, #56). Stage `nvidia-smi` so `modelctl` can read `compute-capability` and `vram`.
- `modelctl` cannot check driver CUDA version: `install` and `connect-plug-hardware-observe` run `python3 -m myna.server.cuda_probe <cuda>` before `use-engine --auto` (plug `network-bind` on hooks because `cuInit` calls `listen()`).
- `snap-confine` admits `/dev/nvidia-uvm` only if it exists at service start (LP: #2178218), which udev may create after boot. Pass `--restart-if-late-device /dev/nvidia-uvm` on `nvidia-gpu` launchers so the server exits 1 when the node appears within 30 s and systemd restarts it admitted.
- Never drive a CUDA session via IOBinding onto host buffers rewritten in place between runs (device copies happen at bind time, yielding stale outputs).
- `use-engine nvidia-gpu` on a machine with no GPU is not refused by `modelctl`: it warns "No model for nvidia-gpu fits", installs the 1.5 GB `gpu-nvidia` component (about 2 min, a download, not a hang), switches to the engine with no model and exits 0. `status` then carries the notice Settings shows and the server fails "no active model" until systemd gives up. Sideloaded the component is not in the store and the command exits 1 on the spot, leaving cpu active. `--auto` scores the engine out and settles on cpu either way. `tests/spread/engine-no-model` holds the sideloaded half; `dev/lab/probes/no-model-fits*.sh` run the store half.

## AMD NPU engine

- `amd-npu` (myna-whisper) runs myna-server in-process over FastFlowLM's Whisper engine libraries through our shim (`server/native/amd_npu_whisper`). Never ship FastFlowLM's `flm` server or its release tarball, and never work around AMD defects with LD_PRELOAD, patched AMD binaries or process recycling.
- The `amd-npu-runtime` component holds only the proven closure: `libwhisper_npu.so` and `libq4_npu_eXpress.so` built from FastFlowLM's flm-dev-kit (MIT) with its own makefiles and g++-13, `libhrx.so.0` from the FastFlow SDK release, `libgomp.so.1` (core24 lacks it), the shim and the five xclbins (AMD binaries, shipped unmodified). `whisper-snap/amd-npu-runtime/assemble.sh` fetches every input by pinned commit or release and checks its sha256 (`pins.env`, `flm.sha256`); `dev/prepare.sh` stages the shim source for the part.
- The engine sources, the headers the shim is built against and the xclbins are one unit: a type crossing the C++ boundary changed layout in v1.0.8 without any mangled name changing, and the flm application's `src/include` has diverged from flm-dev-kit's. The shim uses flm-dev-kit's headers. Move the pin only with `amd-npu-runtime/pin.sh <checkout>`, then rebuild everything and rerun the gated NPU tests.
- The xclbins belong to the runtime, not the model: libwhisper_npu loads them from `<runtime>/xclbins/<model dir basename>/`, never from the model directory, and the Hugging Face model repo's copies differ from the ones the library was built with.
- The libraries resolve each other through an `$ORIGIN` runpath; the runtime manifest sets only `AMD_NPU_RUNTIME`, no `LD_LIBRARY_PATH`. `assemble.sh` refuses a library whose dependencies resolve neither from `lib/` that way nor from core24.
- No `process-control`: since HRX 2026.10.13 libhrx maps NPU buffers `MAP_LOCKED` only when the limit allows, so the runtime works at the default 8 MiB even without `CAP_IPC_LOCK` (the 2026.09.15 runtime failed in `hrx_buffer_allocate` there). Only the `accel` plug (snapd 2.71, auto-connects) is needed, on the daemon and the hooks that probe.
- modelctl's `type: npu` requires PCI class 0x12xx and XDNA reports 0x1180, so the engine matches `vendor-id: 0x1022`/`device-id: 0x17f0` with no type. modelctl cannot check the driver or firmware, and old firmware can transcribe garbage without an error, so the probe applies AMD's `flm validate` boundary (XDNA2, amdxdna 0.6+, 8 columns, firmware 1.1+; not its memlock rule, which the runtime no longer needs) and then a known-answer transcription, and the hooks that re-select an installed engine run `python3 -m myna.server.npu_probe` when amd-npu is active and fall back with `NPU_FAILED` set when it fails. Selection (`scripts/engine-select.sh`) runs `--device-only` first and picks amd-npu by name when it passes; `--auto` must never run on an XDNA2 machine whose NPU failed (`--present`), as modelctl would pick it. `use-engine` runs no hook, so the server applies the same checks at start, the known answer on an engine it closes once that passes (the first session loads afresh, so an unused engine holds no NPU model): a refusal fails every session with the probe's reason and keeps the server up (no restart loop, no CPU fallback, no engine switch).
- The decoder's no-speech skip (`Window.silent`, `no_speech_prob > 0.6 and avg_logprob < -1.0`) never fires on large-v3-turbo-npu: `<|nospeech|>`'s logit after the start token is -13.1 against a maximum of 8.6, so `no_speech_prob` is 0.0000 on silence, noise and a tone as on speech (measured on Strix, 2026-12-24, 900 windows). The skip cannot drop speech, and silence is kept out only by the Silero filter in front of the decoder, which drops the whole utterance in 12 of 75 FLEURS clips scaled to a median rms of 0.003 (none at 0.03).
