# whisper-snap

Whisper speech-to-text inference snap for Myna, following the common Myna
inference-snap pattern.

The snap serves the Myna session API (WebSocket over a Unix domain socket)
via `myna-server` — the same faster-whisper adapter the testbed harness
measures. It has **no microphone access**: clients capture audio and push
PCM frames.

**Status:** model weights ship as per-model snap components (T15) — the
service needs no network and downloads nothing at runtime. A `cpu` engine
(baked-in venv) and the `nvidia-gpu` engine with its `gpu-nvidia` runtime
component are both verified, the GPU one on an RTX 4080 Laptop GPU (Jetson and
other Tegra integrated GPUs are not supported: Myna runs on their CPU). The
`amd-npu` engine runs on AMD XDNA2 NPUs (below).
Confined clients reach the socket via the `inference-provider` content share
(T14c, below); identity-based access control remains T17.

## Build

```shell
./dev/prepare.sh            # stage the myna wheel and the NPU shim source
./dev/download-models.sh    # fetch the weights into components/
snapcraft pack
```

The `amd-npu-runtime` part fetches FastFlowLM's Whisper engine sources and
xclbins and the FastFlow SDK (about 30 MB) at build time, each by pinned
commit or release and checked against its sha256 (`amd-npu-runtime/pins.env`,
`amd-npu-runtime/flm.sha256`), and builds the engine libraries from source
with g++-13. The xclbins and libhrx are shipped unmodified, with FastFlowLM's
`LICENSE_BINARY.txt` (share/doc/fastflowlm in the component), as that licence
requires. To move the pin, check FastFlowLM out at the new commit and run
`amd-npu-runtime/pin.sh <checkout>`.

## Install and verify

Model weights are snap *components* (separate `.comp` files). On a sideload
they must be installed **in the same command** as the snap — otherwise the
install/refresh hook tries to fetch them from the store and fails
(`snap not known to the store`). Pass the model components you want; any
subset works, since the install hook keeps an installed model when the engine's
default is missing:

```shell
sudo snap install --dangerous \
    ./myna-whisper_*.snap \
    ./myna-whisper+model-tiny.comp \
    ./myna-whisper+model-base.comp \
    ./myna-whisper+model-small.comp
# (./myna-whisper+gpu-nvidia.comp is the GPU stack — only on a CUDA box.)

sudo snap connect myna-whisper:hardware-observe
sudo snap connect myna-whisper:opengl   # if not auto-connected

# Sideloaded snaps don't auto-connect interfaces before the install hook,
# so select the engine manually once:
sudo myna-whisper.whisper use-engine --auto --assume-yes
sudo snap restart myna-whisper.server
```

Watch the server: `sudo snap logs -f myna-whisper.server`. The socket appears at
`/var/snap/myna-whisper/common/share/provider/myna.sock`.

Transcribe a fixture clip through the snap (from the repo root):

```shell
uv run python dev/transcribe.py \
    --socket /var/snap/myna-whisper/common/share/provider/myna.sock quiet-weather
```

## Confined clients (the `provider` slot)

The snap exposes `$SNAP_COMMON/share/provider` (the session socket and the
`provider.env` naming it) as a writable content share so strictly-confined clients — the `myna` dictation
snap (`myna-snap/`) — can reach it:

```shell
sudo snap connect myna:backend myna-whisper:provider
```

The share then appears in the client as `$SNAP_DATA/backend/provider/`, holding
`provider.env` and `myna.sock` (snapd suffixes `-2`, `-3` for further providers).
Access control is "an admin connected the plug"; identity-based control is
T17. Unconfined clients keep using the socket path directly.

## Model selection

```shell
myna-whisper.whisper list-models               # tiny / base / small (+ large-v3, large-v3-turbo on the nvidia-gpu engine)
sudo myna-whisper.whisper use-model base       # installs the model component, restarts server
myna-whisper.whisper show-engine               # active engine + model options
```

Switching a model installs that model's component (weights are already in the
snap revision); nothing is fetched from the network at runtime.

## Compute precision

`show-model` reports the precision of the packaged CTranslate2 weights. All
five model components currently contain FP16 weights. Runtime precision is a
separate engine setting:

```shell
myna-whisper.whisper get compute-type
sudo myna-whisper.whisper set compute-type=auto
sudo myna-whisper.whisper set compute-type=int8
sudo myna-whisper.whisper set compute-type=float32
```

`set` restarts the service unless `--no-restart` is passed. On the CPU engine,
`auto` selects the measured per-model default: INT8 for `tiny`, FP32 for
`base` and `small`. Explicit `int8` favors speed and `float32` favors accuracy.
On this CPU, CTranslate2 resolves `int8` to `int8_float32`: linear and embedding
weights use INT8 while the remaining computation uses FP32. The effective type
is logged when the model loads:

```shell
sudo snap logs myna-whisper.server | grep 'effective CTranslate2 compute type'
```

`int8_float32` may also be selected explicitly, though it is equivalent to
`int8` on supported CPUs.

## AMD NPU engine

Powered by [FastFlowLM](https://github.com/ROCm/FastFlowLM).

The `amd-npu` engine runs Whisper large-v3-turbo on the NPU of AMD Ryzen AI
300 and Ryzen AI Max processors (XDNA2, PCI `1022:17f0`: Strix Point,
Krackan, Strix Halo). XDNA1 NPUs (Phoenix, Hawk Point, `1022:1502`) are not
supported. `myna-server` drives the NPU itself through FastFlowLM's Whisper
engine libraries (the `amd-npu-runtime` component); FastFlowLM's own server
is not shipped. The engine offers one model, `large-v3-turbo-npu` (4-bit,
653 MB), transcribes commit-on-finalize only (the `streaming` key does not
apply). The hooks select it where the NPU passes the driver, firmware and
column checks below, ahead of a GPU.

### Requirements

- The `amdxdna` driver bound to the NPU, with `/dev/accel/accel0` present.
  It is in Linux 6.14 and later: on Ubuntu 24.04 that means the HWE 7.0 or
  the OEM 6.17 kernel; the 6.8 GA kernel has no driver.
- NPU firmware 1.1 or later, AMD's floor (`flm validate`), which the probe
  enforces. Read the loaded version with
  `cat /sys/class/accel/accel0/device/fw_version`. Strix Halo has worked on
  1.0.0.166, but Krackan on 1.0.0.63 with the 7.0 kernel transcribed garbage
  with no error, so the engine is refused below 1.1. Ubuntu 26.04 and later
  ship 1.1.2.x (as `npu_7.sbin`, which kernels from 7.0 load). Ubuntu
  24.04's linux-firmware still has 1.0.x; the update is requested in
  [LP: #2170403](https://bugs.launchpad.net/bugs/2170403).
- The probe also checks AMD's other `flm validate` rules: amdxdna driver 0.6
  or later and an NPU with 8 columns.
- snapd 2.71 or later, for the `accel` interface. It auto-connects; check
  with `snap connections myna-whisper`.
- An AVX-512 CPU, which every XDNA2 processor has.

### Install and select

On a sideload, install the NPU components with the snap:

```shell
sudo snap install --dangerous \
    ./myna-whisper_*.snap \
    ./myna-whisper+model-tiny.comp \
    ./myna-whisper+amd-npu-runtime.comp \
    ./myna-whisper+model-large-v3-turbo-npu.comp
sudo snap connect myna-whisper:hardware-observe
```

To select it by hand, or leave it for the cpu engine:

```shell
sudo myna-whisper.whisper use-engine amd-npu --assume-yes
sudo myna-whisper.whisper use-engine cpu --assume-yes
```

The server checks the NPU when it starts: the requirements above, then a
known clip transcribed on the NPU, after which it unloads the model again
until the first dictation. On a machine
that fails, every dictation fails with the reason, which Myna Settings shows
under Diagnostics and `snap logs myna-whisper` records; the server keeps
running and does not switch engines, so select `cpu`. The hooks
apply the same check on a refresh or a hardware-observe connection, and move
a failing install back to the cpu or GPU engine themselves.

### Memory

- While the model is loaded the driver holds about 720 MiB of NPU buffers,
  which do not show in the server's RSS. An idle unload returns all but
  about 64 MiB of them. The encoder's cache of dequantised
  weights is off (`WHISPER_CACHE_DEQUANT=0`): it would add 1.3 GiB for
  0.17 s off the median finalize. The start-up check loads the model and
  unloads it once the NPU passes, so until the first dictation the server
  holds only the runtime's 64 MiB; that dictation pays one extra load.
- No `process-control` or raised memlock limit is needed: the NPU runtime
  locks its mappings only when the limit allows, and runs at the default
  8 MiB (measured outside the snap; not yet inside it).

## Idle behaviour

The server unloads the model after an idle period, freeing the bulk of its
memory (and most of the GPU VRAM); the next request reloads it (you'll see a
brief "loading…" via `progress.phase`). Tune or disable it:

```shell
sudo myna-whisper.whisper set sleep-idle-seconds=600   # default 0 = never on a timer, only when memory is low
sudo snap restart myna-whisper.server
```

Full process/VRAM release on idle (socket activation) is blocked upstream:
`modelctl run` forks the server without passing the listening socket, so the
snap uses in-process unload for now.
