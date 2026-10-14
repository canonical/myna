"""Whether this machine can run the amd-npu engine:

    python3 -m myna.server.npu_probe [--model DIR --npu-runtime DIR | --device-only]

exits 0 when it can, and 1 with the reason on stderr when it cannot.

modelctl matches the engine on the NPU's PCI id alone, which says nothing of
the driver, the firmware or the runtime. The device checks: an XDNA2 NPU
(PCI 1022:17f0) bound to amdxdna, its /dev/accel node answering the firmware
query, and AVX-512, which the AMD libraries use throughout. Then a
transcription of a bundled clip on the real engine, compared with its known
words, because firmware the runtime cannot drive does not fail: Krackan on
firmware 1.0.0.63 returns "!!!!" for every window with no error, while
Strix Halo on 1.0.0.166 works. There is no firmware floor for that reason;
the version is reported. ``--model`` and ``--npu-runtime`` default to the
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
import resource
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
_CAP_IPC_LOCK = 14

# DRM_IOCTL_AMDXDNA_GET_INFO with DRM_AMDXDNA_QUERY_FIRMWARE_VERSION
# (include/uapi/drm/amdxdna_accel.h): DRM_IOWR('d', 0x40 + 7, 16 bytes).
_GET_INFO = struct.Struct("=IIQ")
_IOCTL_GET_INFO = (3 << 30) | (_GET_INFO.size << 16) | (ord("d") << 8) | (0x40 + 7)
_QUERY_FIRMWARE_VERSION = 8


@dataclass(frozen=True)
class Machine:
    sys: Path = Path("/sys")
    dev: Path = Path("/dev")
    cpuinfo: Path = Path("/proc/cpuinfo")


MACHINE = Machine()


def query_firmware(node: Path) -> tuple[int, int, int, int]:
    """The NPU firmware's major, minor, patch and build, from the driver."""
    version = (ctypes.c_uint32 * 4)()
    request = bytearray(
        _GET_INFO.pack(_QUERY_FIRMWARE_VERSION, ctypes.sizeof(version), ctypes.addressof(version))
    )
    fd = os.open(node, os.O_RDWR | os.O_CLOEXEC)
    try:
        fcntl.ioctl(fd, _IOCTL_GET_INFO, request)
    finally:
        os.close(fd)
    major, minor, patch, build = version
    return major, minor, patch, build


def _read(path: Path) -> str:
    return path.read_text().strip()


def _accel_nodes(machine: Machine) -> list[Path] | str:
    """The XDNA2 NPUs' /dev/accel nodes, or why there are none. Without a
    readable sysfs, every accel node is a candidate."""
    try:
        pci = sorted((machine.sys / "bus/pci/devices").iterdir())
    except OSError:
        nodes = sorted((machine.dev / "accel").glob("accel*"))
        return nodes or "no /dev/accel device"
    npus = [d for d in pci if (_read(d / "vendor"), _read(d / "device")) == _PCI_ID]
    if not npus:
        return "no AMD XDNA2 NPU (PCI 1022:17f0)"
    bound = [machine.dev / "accel" / a.name for d in npus for a in sorted(d.glob("accel/accel*"))]
    if not bound:
        return (
            f"the NPU at {npus[0].name} has no accel device: the amdxdna driver is not bound "
            "(it needs Linux 6.14 or newer)"
        )
    return bound


def device_unusable_because(
    machine: Machine, firmware: Callable[[Path], tuple[int, int, int, int]]
) -> tuple[str | None, Path | None, str | None]:
    """(why not, or None; the NPU's accel node; its firmware version)."""
    nodes = _accel_nodes(machine)
    if isinstance(nodes, str):
        return nodes, None, None
    flags = machine.cpuinfo.read_text().split()
    if not all(flag in flags for flag in _AVX512):
        return "the CPU lacks AVX-512, which the AMD NPU libraries are built for", None, None
    try:
        version = ".".join(map(str, firmware(nodes[0])))
    except OSError as exc:
        return f"cannot query the NPU firmware on {nodes[0]}: {exc.strerror}", nodes[0], None
    return None, nodes[0], version


def _has_cap_ipc_lock(status: Path = Path("/proc/self/status")) -> bool:
    for line in status.read_text().splitlines():
        if line.startswith("CapEff:"):
            return bool(int(line.split()[1], 16) >> _CAP_IPC_LOCK & 1)
    return False


def _memlock_note() -> str:
    """The locked-memory limit, when it may be why the runtime failed: libhrx
    maps its buffers MAP_LOCKED."""
    soft, _hard = resource.getrlimit(resource.RLIMIT_MEMLOCK)
    if soft == resource.RLIM_INFINITY or _has_cap_ipc_lock():
        return ""
    return f" (RLIMIT_MEMLOCK {soft // 1024} KiB without CAP_IPC_LOCK)"


def known_answer_unusable_because(
    model_dir: Path,
    runtime_dir: Path,
    *,
    engine_factory: Callable[[Path, Path], Any] | None = None,
    tokenizer: Any = None,
) -> str | None:
    """None when the engine transcribes the bundled clip, else why not."""
    import numpy as np

    from myna.testbed.amd_npu.decode import Decoder, Tokenizer
    from myna.testbed.amd_npu.engine import NpuEngine, NpuError
    from myna.testbed.amd_npu.frontend import log_mel
    from myna.testbed.metrics import word_error_rate

    with wave.open(str(_CLIP)) as clip:
        pcm = np.frombuffer(clip.readframes(clip.getnframes()), "<i2")
    samples = (pcm / 32768).astype(np.float32)
    tokenizer = tokenizer or Tokenizer.from_file(str(model_dir / "tokenizer.json"))
    decoder = Decoder(tokenizer, temperatures=(0.0,), log_prob_threshold=-1.0)
    try:
        engine = (engine_factory or NpuEngine)(runtime_dir, model_dir)
    except NpuError as exc:
        return f"the NPU engine failed: {exc}{_memlock_note()}"
    try:
        window = decoder.decode(engine, log_mel(samples), language=tokenizer.language_token("en"))
    except NpuError as exc:
        return f"the NPU engine failed: {exc}"
    finally:
        engine.close()
    text = tokenizer.decode(window.tokens).strip()
    wer = word_error_rate(KNOWN_ANSWER, text).rate
    if wer > _MAX_WER:
        return f"the NPU transcribed a known clip as {text!r} ({wer:.0%} WER)"
    return None


def _default(variable: str, component: str) -> str | None:
    if variable in os.environ:
        return os.environ[variable]
    if "SNAP_COMPONENTS" in os.environ:
        return str(Path(os.environ["SNAP_COMPONENTS"]) / component)
    return None


def main(argv: Sequence[str] | None = None) -> int:
    parser = argparse.ArgumentParser(prog="npu_probe", description=__doc__.split("\n\n")[0])
    parser.add_argument(
        "--model", type=Path, default=_default("MODEL_DIR", "model-large-v3-turbo-npu")
    )
    parser.add_argument(
        "--npu-runtime", type=Path, default=_default("AMD_NPU_RUNTIME", "amd-npu-runtime")
    )
    parser.add_argument("--device-only", action="store_true")
    args = parser.parse_args(argv)
    if not args.device_only and (args.model is None or args.npu_runtime is None):
        parser.error("the known-answer check needs --model and --npu-runtime (or --device-only)")

    reason, _node, firmware = device_unusable_because(MACHINE, query_firmware)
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
    found = f" (firmware {firmware})" if firmware else ""
    print(f"no usable AMD NPU{found}: {reason}", file=sys.stderr)
    return 1


if __name__ == "__main__":
    sys.exit(main())
