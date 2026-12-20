"""``--device auto``: the engine this machine can run, NPU, then CUDA, then CPU.

The probes are the ones the snap hooks run (``npu_probe``, ``cuda_probe``); the
cascade is the one ``whisper-snap/scripts/engine-select.sh`` used to carry. A
probe returns why the device cannot be used, or None.
"""

from __future__ import annotations

import logging
from collections.abc import Callable
from pathlib import Path

from myna.server import cuda_probe, npu_probe
from myna.server.profiles import CPU, CUDA, Profile

NPU = "npu"
log = logging.getLogger("myna.server")


def npu_unusable(model: Path, runtime: Path) -> str | None:
    reason, firmware = npu_probe.device_verdict()
    if reason is not None:
        return npu_probe.unusable_message(reason, firmware)
    missing = next((p for p in (model, runtime) if not p.is_dir()), None)
    if missing is not None:
        return f"{missing} is not a directory"
    return npu_probe.known_answer_unusable_because(model, runtime)


def cuda_unusable(min_version: tuple[int, int]) -> str | None:
    return cuda_probe.unusable_because(1000 * min_version[0] + 10 * min_version[1])


def select(
    profile: Profile,
    *,
    npu: tuple[Path, Path] | None = None,
    npu_check: Callable[[Path, Path], str | None] | None = None,
    cuda_check: Callable[[tuple[int, int]], str | None] | None = None,
) -> str:
    """``npu`` (model dir, runtime dir) is given when the NPU engine is
    configured; the first usable of NPU, CUDA and CPU wins."""
    if npu is not None:
        reason = (npu_check or npu_unusable)(*npu)
        if reason is None:
            return NPU
        log.info("not using the NPU: %s", reason)
    if profile.cuda_min_version is not None:
        reason = (cuda_check or cuda_unusable)(profile.cuda_min_version)
        if reason is None:
            return CUDA
        log.info("not using CUDA: %s", reason)
    return CPU
