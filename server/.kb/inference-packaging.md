# Preface

Read when adding or changing an inference snap, model/runtime component, engine manifest, hook, or confinement interface.

Read the top-level `.kb/agents.md` file before continuing below.


# Architecture

Each model family is a strictly confined snap packaging `myna-server`, a Unix-socket WebSocket service on the `provider` content slot (content id `inference-provider`), and model/runtime snap components. Servers have no microphone access. Because other Canonical inference snaps (e.g. `gemma4`) share `inference-provider`, Myna Settings identifies speech models by known `ModelFamily` snap name or a `task: speech-to-text` slot attribute (only the unpublished fake snap carries `task`; the store rejects unknown slot attributes).

All inference snaps share the `modelctl` control vocabulary and engine/runtime/model manifest layout. Upstream source of truth: https://github.com/canonical/inference-snaps-cli


# Important

- Keep the `modelctl` release aligned across inference snaps.
- Declare `capabilities: [realtime-transcription]` in every model manifest. Set `format` only for modelctl-supported formats (`CTranslate2` for faster-whisper); leave unset for ONNX, `.nemo`, and safetensors.
- Expose `$SNAP_COMMON/share/provider` with `write` (not `read`): named-socket `connect()` over a bind mount requires rw AppArmor rules.
- `myna-server --share-provider` is the sole writer of `provider.env` (`SNAP_NAME`, `SNAP_INSTANCE_NAME`, `UNIX_SOCKET`). Never pass `modelctl run --share-provider` (omits `UNIX_SOCKET`).
- Plug `network-bind` for Unix-socket `listen()`; never add `network` for runtime downloads.
- Plug `hardware-observe` only on apps/hooks that run hardware discovery; plug `system-observe` only on servers reading PSI (`/proc/pressure/memory`, currently Parakeet).
- **Offline/sideload install hook** - The CPU fallback must not require the store: Whisper's CPU default (`base`) cannot be fetched offline/sideloaded, so the install hook reads `engines/` and `models/` directly to seed `cache.active-model` with the first installed model (default first).
- **Multi-engine re-selection** - Add a `connect-plug-hardware-observe` hook so sideloads or delayed store grants re-score engines once connected. Skip when no engine is active (auto-connect precedes install) and never exit non-zero (which undoes the connection).
- Set `ws.unix-socket` to `$SNAP_COMMON/share/provider/myna.sock` in `install` and unconditionally in `post-refresh` (never revive retired `socket.path`).
- Keep `snap/hooks/` to actual snap hooks. Every engine directory needs its server entry point and `engine.yaml`. Keep `streaming` configurable; never hardcode `--streaming` in launchers.
- Validate packaging with `server/tests/test_snap_packaging.py`, `make lint-snaps`, and the spread adapter smoke test (sideload connections, streaming propagation).

## GPU engines

- Ship the GPU stack as a runtime component with its own `site-packages`, invoked with base `python3` so CPU packages stay off `sys.path`; plug `opengl` on the daemon for device nodes and host `libcuda.so.1`.
- An ONNX Runtime CUDA session that fails to load falls back to CPU silently: always verify `session.get_providers()` (`get_available_providers()` only reflects build options).
- Pin `nvidia-*` wheels explicitly beside `onnxruntime-gpu` (1.27's `[cuda,cudnn]` extras point to empty `-cu13` placeholders on PyPI).
- Keep ONNX Runtime's CUDA arena at default power-of-two growth (`kSameAsRequested` fragments on variable streaming lengths and exhausts 12 GB in <30 s).
- Match GPU engines on `compute-capability` (lowest SASS in loaded `.so` `.nv_fatbin`: CUDA 13 starts at 7.5; matching `vendor-id` alone breaks Pascal at `cublasCreate`, #56). Stage `nvidia-smi` so `modelctl` can read `compute-capability` and `vram`.
- `modelctl` cannot check driver CUDA version: `install` and `connect-plug-hardware-observe` run `python3 -m myna.server.cuda_probe <cuda>` before `use-engine --auto` (plug `network-bind` on hooks because `cuInit` calls `listen()`).
- `snap-confine` admits `/dev/nvidia-uvm` only if it exists at service start (LP: #2178218), which udev may create after boot. Pass `--restart-if-late-device /dev/nvidia-uvm` on `nvidia-gpu` launchers so the server exits 1 when the node appears within 30 s and systemd restarts it admitted.
- Never drive a CUDA session via IOBinding onto host buffers rewritten in place between runs (device copies happen at bind time, yielding stale outputs).
