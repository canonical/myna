"""``--device auto``: the engine this machine can run, NPU, then CUDA, then CPU.

The probes are the ones the snap hooks run (``npu_probe``, ``cuda_probe``); the
cascade is the one ``whisper-snap/scripts/engine-select.sh`` used to carry. A
probe returns why the device cannot be used, or None.
"""

from __future__ import annotations

import logging
from collections.abc import Callable
from pathlib import Path

from myna.server import cuda_probe, npu_probe, qualcomm_npu_probe
from myna.server.profiles import CPU, CUDA, Profile

NPU = "npu"
# The NPU engine that serves a family's model.
NPU_ADAPTERS = {"whisper": "amd-npu", "parakeet": "qualcomm-npu"}
log = logging.getLogger("myna.server")


def npu_unusable(model: Path, runtime: Path) -> str | None:
    reason, firmware = npu_probe.device_verdict()
    if reason is not None:
        return npu_probe.unusable_message(reason, firmware)
    missing = next((p for p in (model, runtime) if not p.is_dir()), None)
    if missing is not None:
        return f"{missing} is not a directory"
    return npu_probe.known_answer_unusable_because(model, runtime)


def qualcomm_npu_unusable(model: Path, runtime: Path) -> str | None:
    reason = qualcomm_npu_probe.unusable_because(model, runtime)
    return None if reason is None else qualcomm_npu_probe.unusable_message(reason)


def npu_check(adapter: str) -> Callable[[Path, Path], str | None]:
    return qualcomm_npu_unusable if adapter == "qualcomm-npu" else npu_unusable


def npu_glance(adapter: str) -> Callable[[Path, Path], str | None]:
    """`npu_check` without opening the NPU, for a process that will not serve:
    a server may be using it at that moment."""

    def glance(model: Path, runtime: Path) -> str | None:
        if adapter == "qualcomm-npu":
            reason = qualcomm_npu_probe.device_unusable_because()
        else:
            reason, _firmware = npu_probe.device_verdict()
        missing = next((p for p in (model, runtime) if not p.is_dir()), None)
        return reason or (None if missing is None else f"{missing} is not a directory")

    return glance


def cuda_unusable(min_version: tuple[int, int]) -> str | None:
    return cuda_probe.unusable_because(1000 * min_version[0] + 10 * min_version[1])


def select(
    profile: Profile,
    *,
    npu: tuple[Path, Path] | None = None,
    npu_check: Callable[[Path, Path], str | None] | None = None,
    cuda_check: Callable[[tuple[int, int]], str | None] | None = None,
    on_npu_refused: Callable[[str], None] | None = None,
) -> str:
    """``npu`` (model dir, runtime dir) is given when the NPU engine is
    configured; the first usable of NPU, CUDA and CPU wins. ``on_npu_refused``
    hears why a configured NPU was passed over."""
    if npu is not None:
        reason = (npu_check or npu_unusable)(*npu)
        if reason is None:
            return NPU
        log.warning("not using the NPU: %s", reason)
        if on_npu_refused is not None:
            on_npu_refused(reason)
    if profile.cuda_min_version is not None:
        reason = (cuda_check or cuda_unusable)(profile.cuda_min_version)
        if reason is None:
            return CUDA
        log.info("not using CUDA: %s", reason)
    return CPU
