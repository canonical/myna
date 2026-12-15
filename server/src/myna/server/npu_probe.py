"""Whether this machine can run the amd-npu engine:

    python3 -m myna.server.npu_probe [--model DIR --npu-runtime DIR | --device-only | --present]

exits 0 when it can, and 1 with the reason on stderr when it cannot.

``--present`` only asks whether there is an XDNA2 at all, silently.

modelctl matches the engine on the NPU's PCI id alone, which says nothing of
the driver, the firmware or the runtime. The device checks are AMD's support
boundary, ported from FastFlowLM's `flm validate` (sanity_check_npu_stack in
src/src/main.cpp, MIT, at the commit assemble.sh pins): an XDNA2 NPU (PCI
1022:17f0, which FLM's own platform probe is a stand-in for) bound to
amdxdna, driver 0.6 or newer, eight AIE columns, and NPU firmware 1.1 or
newer (below it, Krackan returns "!!!!" for every window with no error).
FLM's memlock rule is not ported: it asks for 100 MiB of RLIMIT_MEMLOCK, but
HRX 2026.10.13 maps its buffers MAP_LOCKED only when it can, and the engine
runs at the default 8 MiB without CAP_IPC_LOCK. AVX-512, which the AMD
libraries use throughout, is checked too. Last comes a transcription of a
bundled clip on the real engine, compared with its known words, because a
stack inside the boundary can still answer garbage. The hooks run this
command; the server applies the same checks at start (myna.testbed.amd_npu).
``--model`` and ``--npu-runtime`` default to the
engine's MODEL_DIR and AMD_NPU_RUNTIME, then, in a hook, which has neither,
to the installed components under $SNAP_COMPONENTS; a component that is not
installed fails the probe. ``--device-only`` skips the transcription.

The clip is LibriSpeech dev-clean 174-168635-0000 (Panayotov et al., CC BY
4.0), 4.5 s.
"""

from __future__ import annotations

import argparse
import ctypes
import fcntl
import os
import struct
import sys
import wave
from collections.abc import Callable, Sequence
from dataclasses import dataclass
from pathlib import Path
from typing import Any

KNOWN_ANSWER = "he had never been father lover husband friend"
_CLIP = Path(__file__).with_name("npu_known_answer.wav")
# One word in four may differ; garbage misses them all.
_MAX_WER = 0.25

_PCI_ID = ("0x1022", "0x17f0")
_AVX512 = ("avx512f", "avx512bw", "avx512vl", "avx512dq")

# DRM_IOCTL_AMDXDNA_GET_INFO (include/uapi/drm/amdxdna_accel.h):
# DRM_IOWR('d', 0x40 + 7, 16 bytes), with the parameters FLM queries.
_GET_INFO = struct.Struct("=IIQ")
_IOCTL_GET_INFO = (3 << 30) | (_GET_INFO.size << 16) | (ord("d") << 8) | (0x40 + 7)
_QUERY_AIE_METADATA = 1
_QUERY_FIRMWARE_VERSION = 8
_AIE_METADATA_SIZE = 64  # col_size u32, cols u16, rows u16, then 56 bytes of tiles

# DRM_IOCTL_VERSION: DRM_IOWR('d', 0, struct drm_version), 64 bytes on LP64.
_DRM_VERSION = struct.Struct("@iiiQQQQQQ")
_IOCTL_DRM_VERSION = (3 << 30) | (_DRM_VERSION.size << 16) | (ord("d") << 8)

# `flm validate`'s thresholds.
_MIN_COLUMNS = 8
_MIN_DRIVER = (0, 6)


@dataclass(frozen=True)
class NpuInfo:
    firmware: tuple[int, int, int, int]
    columns: int
    driver: tuple[int, int] | None  # None when the driver does not answer


@dataclass(frozen=True)
class Machine:
    sys: Path = Path("/sys")
    dev: Path = Path("/dev")
    cpuinfo: Path = Path("/proc/cpuinfo")


MACHINE = Machine()


def _get_info(fd: int, param: int, size: int) -> bytes:
    buffer = ctypes.create_string_buffer(size)
    request = bytearray(_GET_INFO.pack(param, size, ctypes.addressof(buffer)))
    fcntl.ioctl(fd, _IOCTL_GET_INFO, request)
    return buffer.raw


def query_npu(node: Path) -> NpuInfo:
    """What the amdxdna driver says of the NPU behind ``node``."""
    fd = os.open(node, os.O_RDWR | os.O_CLOEXEC)
    try:
        firmware = struct.unpack("=4I", _get_info(fd, _QUERY_FIRMWARE_VERSION, 16))
        (cols,) = struct.unpack_from("=4xH", _get_info(fd, _QUERY_AIE_METADATA, _AIE_METADATA_SIZE))
        version = bytearray(_DRM_VERSION.size)
        try:
            fcntl.ioctl(fd, _IOCTL_DRM_VERSION, version)
            driver: tuple[int, int] | None = _DRM_VERSION.unpack(version)[:2]
        except OSError:
            driver = None
    finally:
        os.close(fd)
    return NpuInfo(firmware, cols, driver)


def _read(path: Path) -> str:
    return path.read_text().strip()


def _npus(machine: Machine) -> list[Path]:
    """The XDNA2 NPUs' PCI directories; OSError without a readable sysfs."""
    pci = sorted((machine.sys / "bus/pci/devices").iterdir())
    return [d for d in pci if (_read(d / "vendor"), _read(d / "device")) == _PCI_ID]


def npu_present(machine: Machine) -> bool:
    try:
        return bool(_npus(machine))
    except OSError:
        return False


def _accel_nodes(machine: Machine) -> list[Path] | str:
    """The XDNA2 NPUs' /dev/accel nodes, or why there are none. Without a
    readable sysfs, every accel node is a candidate."""
    try:
        npus = _npus(machine)
    except OSError:
        nodes = sorted((machine.dev / "accel").glob("accel*"))
        return nodes or "no /dev/accel device"
    if not npus:
        return "no AMD XDNA2 NPU (PCI 1022:17f0)"
    bound = [machine.dev / "accel" / a.name for d in npus for a in sorted(d.glob("accel/accel*"))]
    if not bound:
        return (
            f"the NPU at {npus[0].name} has no accel device: the amdxdna driver is not bound "
            "(it needs Linux 6.14 or newer)"
        )
    return bound


def _unsupported(info: NpuInfo) -> str | None:
    """Why `flm validate` would refuse this NPU, or None."""
    major, minor = info.firmware[:2]
    if not (major > 1 or (major == 1 and minor >= 1)):
        shown = ".".join(map(str, info.firmware))
        return (
            f"the NPU firmware {shown} is older than 1.1, which the AMD NPU libraries need "
            "(update linux-firmware; on Ubuntu 24.04 see LP: #2170403)"
        )
    if info.columns < _MIN_COLUMNS:
        return (
            f"the NPU has {info.columns} columns, "
            f"fewer than the {_MIN_COLUMNS} the AMD NPU libraries need"
        )
    if info.driver is None:
        return (
            "the amdxdna driver version is unknown, not the 0.6 or newer the AMD NPU libraries need"
        )
    if info.driver < _MIN_DRIVER:
        return f"the amdxdna driver {info.driver[0]}.{info.driver[1]} is older than 0.6"
    return None


def device_unusable_because(
    machine: Machine, query: Callable[[Path], NpuInfo]
) -> tuple[str | None, Path | None, str | None]:
    """(why not, or None; the NPU's accel node; its firmware version). Every
    NPU must pass, as in `flm validate`; the node and version are the first
    that does not, else the first."""
    nodes = _accel_nodes(machine)
    if isinstance(nodes, str):
        return nodes, None, None
    flags = machine.cpuinfo.read_text().split()
    if not all(flag in flags for flag in _AVX512):
        return "the CPU lacks AVX-512, which the AMD NPU libraries are built for", None, None
    first: tuple[Path, str] | None = None
    for node in nodes:
        try:
            info = query(node)
        except OSError as exc:
            return f"cannot query the NPU on {node}: {exc.strerror}", node, None
        version = ".".join(map(str, info.firmware))
        first = first or (node, version)
        if (reason := _unsupported(info)) is not None:
            return reason, node, version
    if not (first is not None):
        raise AssertionError("Invariant failed: first is not None")
    return None, *first


def device_verdict() -> tuple[str | None, str | None]:
    """(why this machine's NPU cannot run the engine, or None; its firmware
    version, when it answered)."""
    reason, _node, firmware = device_unusable_because(MACHINE, query_npu)
    return reason, firmware


def unusable_message(reason: str, firmware: str | None) -> str:
    found = f" (firmware {firmware})" if firmware else ""
    return f"no usable AMD NPU{found}: {reason}"


def known_answer_wrong_because(engine: Any, tokenizer: Any) -> str | None:
    """None when ``engine`` transcribes the bundled clip, else what it heard.
    The engine stays open; its NpuError is the caller's."""
    import numpy as np

    from myna.testbed.amd_npu.decode import Decoder
    from myna.testbed.amd_npu.frontend import log_mel
    from myna.testbed.metrics import word_error_rate

    with wave.open(str(_CLIP)) as clip:
        pcm = np.frombuffer(clip.readframes(clip.getnframes()), "<i2")
    samples = (pcm / 32768).astype(np.float32)
    decoder = Decoder(tokenizer, temperatures=(0.0,), log_prob_threshold=-1.0)
    window = decoder.decode(engine, log_mel(samples), language=tokenizer.language_token("en"))
    text = tokenizer.decode(window.tokens).strip()
    wer = word_error_rate(KNOWN_ANSWER, text).rate
    if wer > _MAX_WER:
        return f"the NPU transcribed a known clip as {text!r} ({wer:.0%} WER)"
    return None


def known_answer_unusable_because(
    model_dir: Path,
    runtime_dir: Path,
    *,
    engine_factory: Callable[[Path, Path], Any] | None = None,
    tokenizer: Any = None,
) -> str | None:
    """None when a fresh engine transcribes the bundled clip, else why not."""
    from myna.testbed.amd_npu.decode import Tokenizer
    from myna.testbed.amd_npu.engine import NpuEngine, NpuError

    tokenizer = tokenizer or Tokenizer.from_file(str(model_dir / "tokenizer.json"))
    try:
        engine = (engine_factory or NpuEngine)(runtime_dir, model_dir)
    except NpuError as exc:
        return f"the NPU engine failed: {exc}"
    try:
        return known_answer_wrong_because(engine, tokenizer)
    except NpuError as exc:
        return f"the NPU engine failed: {exc}"
    finally:
        engine.close()


def _default(variable: str, component: str) -> str | None:
    if variable in os.environ:
        return os.environ[variable]
    if "SNAP_COMPONENTS" in os.environ:
        return str(Path(os.environ["SNAP_COMPONENTS"]) / component)
    return None


def main(argv: Sequence[str] | None = None) -> int:
    parser = argparse.ArgumentParser(prog="npu_probe", description=__doc__.split("\n\n")[0])
    parser.add_argument("--model", default=_default("MODEL_DIR", "model-large-v3-turbo-npu"))
    parser.add_argument("--npu-runtime", default=_default("AMD_NPU_RUNTIME", "amd-npu-runtime"))
    parser.add_argument("--device-only", action="store_true")
    parser.add_argument("--present", action="store_true")
    args = parser.parse_args(argv)
    if args.present:
        return 0 if npu_present(MACHINE) else 1
    if not args.device_only and (args.model is None or args.npu_runtime is None):
        parser.error("the known-answer check needs --model and --npu-runtime (or --device-only)")

    reason, _node, firmware = device_unusable_because(MACHINE, query_npu)
    if reason is None and not args.device_only:
        model, runtime = Path(args.model), Path(args.npu_runtime)
        missing = [(n, d) for n, d in (("model", model), ("runtime", runtime)) if not d.is_dir()]
        if missing:
            name, where = missing[0]
            reason = f"the {name} component is not installed ({where})"
        else:
            reason = known_answer_unusable_because(model, runtime)
    if reason is None:
        return 0
    print(unusable_message(reason, firmware), file=sys.stderr)
    return 1


if __name__ == "__main__":
    sys.exit(main())
