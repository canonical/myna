"""Whether this machine can run the qualcomm-npu engine:

    python3 -m myna.server.qualcomm_npu_probe [--model DIR --npu-runtime DIR | --device-only]

exits 0 when it can, and 1 with the reason on stderr when it cannot.

The NPU of a Snapdragon X is its compute DSP (CDSP). Linux runs it as a
remoteproc named ``cdsp`` and programs reach it through FastRPC:
``/dev/fastrpc-cdsp``, buffers from ``/dev/dma_heap/system``, and Qualcomm's
open source ``libcdsprpc.so``. A DSP that says "running" may still answer
nothing (qualcomm/fastrpc#419), and shell files of another firmware build are
refused, so after the device checks comes a transcription of the clip the AMD
probe bundles, compared with its known words, on the real engine.

The runtime directory holds ``lib/libcdsprpc.so`` and ``dsp/``, the DSP files
of the very firmware build the CDSP runs (``fastrpc_shell_unsigned_3`` and what
it loads). They are Qualcomm's and not part of Myna. QNN opens
``libcdsprpc.so`` by name, so ``lib/`` must be on LD_LIBRARY_PATH when the
process starts.

An error on the NPU itself is remembered until the next boot
(``remember_stop``): after a failed memory mapping another try can crash the
kernel, and a restarted server would not know of it.
"""

from __future__ import annotations

import argparse
import contextlib
import ctypes
import json
import os
import sys
import wave
from collections.abc import Callable, Sequence
from dataclasses import dataclass
from pathlib import Path
from typing import Any

from myna.server.npu_probe import _CLIP, _MAX_WER, KNOWN_ANSWER

RPC_LIBRARY = "libcdsprpc.so"
SHELL = "fastrpc_shell_unsigned_3"
ENCODER_FILE = "encoder-model.qnn.onnx"
JOINT_FILE = "decoder_joint-model.fp16.onnx"
MODEL_FILES = (ENCODER_FILE, JOINT_FILE, "nemo128.onnx", "vocab.txt")


def _state_file() -> Path:
    base = os.environ.get("XDG_STATE_HOME") or Path.home() / ".local" / "state"
    return Path(base) / "myna" / "qualcomm-npu-stop.json"


@dataclass(frozen=True)
class Machine:
    sys: Path = Path("/sys")
    dev: Path = Path("/dev")
    boot_id: Path = Path("/proc/sys/kernel/random/boot_id")


MACHINE = Machine()


def remember_stop(reason: str, machine: Machine | None = None) -> None:
    """Keep every process of this user off the NPU until the next boot."""
    path = _state_file()
    with contextlib.suppress(OSError):
        boot = (machine or MACHINE).boot_id.read_text().strip()
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(json.dumps({"boot": boot, "reason": reason}))


def stopped_because(machine: Machine | None = None) -> str | None:
    """The NPU error of this boot, or None."""
    try:
        stop = json.loads(_state_file().read_text())
        boot = (machine or MACHINE).boot_id.read_text().strip()
        return str(stop["reason"]) if stop["boot"] == boot else None
    except (OSError, ValueError, KeyError, TypeError):
        return None


def after_error(error: object) -> str:
    """The reason that stands once a run or a load failed on the NPU."""
    return f"it stopped with an error ({error}). Restart the computer before using it again"


def _cdsp(machine: Machine, attribute: str) -> str | None:
    """An attribute of the CDSP's remoteproc; None on a machine without one."""
    for proc in sorted((machine.sys / "class/remoteproc").glob("remoteproc*")):
        try:
            if (proc / "name").read_text().strip() == "cdsp":
                return (proc / attribute).read_text().strip()
        except OSError:
            continue
    return None


def cdsp_firmware(machine: Machine) -> str | None:
    """The firmware the CDSP runs, relative to a firmware directory."""
    return _cdsp(machine, "firmware")


def device_unusable_because(machine: Machine | None = None) -> str | None:
    """Why no program of this user can reach the NPU, or None. Opens nothing."""
    machine = machine or MACHINE
    state = _cdsp(machine, "state")
    if state is None:
        return "no Qualcomm compute DSP (no remoteproc named cdsp)"
    if state != "running":
        return f"the compute DSP is {state}, not running (its firmware may be missing)"
    for node in (machine.dev / "fastrpc-cdsp", machine.dev / "dma_heap/system"):
        if not node.exists():
            return f"there is no {node}: the kernel has no driver for it"
        if not os.access(node, os.R_OK):
            return f"this user may not open {node}"
    return stopped_because(machine)


def _load(name: str) -> Any:
    return ctypes.CDLL(name)


def files_unusable_because(
    model_dir: Path, runtime_dir: Path, load: Callable[[str], Any] | None = None
) -> str | None:
    """Why the installed files cannot run the engine, or None."""
    for path in (runtime_dir / "dsp" / SHELL, *(model_dir / name for name in MODEL_FILES)):
        if not path.is_file():
            return f"{path} is missing"
    try:
        (load or _load)(RPC_LIBRARY)
    except OSError as exc:
        return f"{RPC_LIBRARY} cannot be loaded, is {runtime_dir / 'lib'} on LD_LIBRARY_PATH? {exc}"
    return None


def unusable_message(reason: str) -> str:
    return f"no usable Qualcomm NPU: {reason}"


def known_answer_wrong_because(model: Any) -> str | None:
    """None when ``model`` transcribes the bundled clip, else what it heard.
    The model stays open; its NpuError is the caller's."""
    import numpy as np

    from myna.testbed.metrics import word_error_rate

    with wave.open(str(_CLIP)) as clip:
        pcm = np.frombuffer(clip.readframes(clip.getnframes()), "<i2")
    tokens, _ = model.transcribe((pcm / 32768).astype(np.float32))
    text = "".join(tokens).strip()
    wer = word_error_rate(KNOWN_ANSWER, text).rate
    if wer > _MAX_WER:
        return f"the NPU transcribed a known clip as {text!r} ({wer:.0%} WER)"
    return None


def unusable_because(
    model_dir: Path,
    runtime_dir: Path,
    *,
    model_factory: Callable[[str, Path], Any] | None = None,
) -> str | None:
    """Every check in turn, the transcription last; None when all pass."""
    reason = device_unusable_because() or files_unusable_because(model_dir, runtime_dir)
    if reason is not None:
        return reason
    from myna.testbed.qualcomm_npu.engine import NpuAbsent, NpuError, ParakeetNpu

    try:
        model = (model_factory or ParakeetNpu)(str(model_dir), runtime_dir)
        try:
            return known_answer_wrong_because(model)
        finally:
            model.close()
    except NpuAbsent as exc:
        return str(exc)
    except NpuError as exc:
        reason = after_error(exc)
        remember_stop(reason)
        return reason


def main(argv: Sequence[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        prog="qualcomm_npu_probe", description=__doc__.split("\n\n")[0]
    )
    parser.add_argument("--model", type=Path)
    parser.add_argument("--npu-runtime", type=Path)
    parser.add_argument("--device-only", action="store_true")
    args = parser.parse_args(argv)
    if args.device_only:
        reason = device_unusable_because()
    elif args.model is None or args.npu_runtime is None:
        parser.error("the known-answer check needs --model and --npu-runtime (or --device-only)")
    else:
        reason = unusable_because(args.model, args.npu_runtime)
    if reason is None:
        return 0
    print(unusable_message(reason), file=sys.stderr)
    return 1


if __name__ == "__main__":
    sys.exit(main())
