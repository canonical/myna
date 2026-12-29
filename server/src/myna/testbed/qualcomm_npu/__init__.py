"""Parakeet TDT 0.6B v3 on a Snapdragon X NPU, in this process.

`ParakeetAdapter` with its model swapped for ``engine.ParakeetNpu``: the same
chunked commit, retries and keyword handling, both networks on the NPU.

The encoder takes one fixed window of 20 s, so no region may be longer. The
cuts are therefore closer than the CPU engine's (``ARM_S``, ``FORCE_CUT_S``)
in batch as in streaming, and a longer force cut is lowered to
``FORCE_CUT_S``.

The NPU passes ``myna.server.qualcomm_npu_probe``'s checks before it serves,
the last a transcription of a known clip. The server runs them at start
(``verify``) and closes the model once they pass, so the NPU holds none until
someone dictates. A refusal holds for the process: every session fails with
its reason, the server stays up, and nothing moves to the CPU.

So does any NPU error, in the checks or in a session, and it holds until the
next boot (``probe.remember_stop``). That is stricter than the amd-npu engine,
which loads a fresh model: after a failed memory mapping the CDSP must be
restarted before the next try, or the kernel may crash, and an error does not
say reliably that it was one.
"""

from __future__ import annotations

import asyncio
import logging
from collections.abc import Callable
from dataclasses import replace
from pathlib import Path
from typing import Any, NoReturn

from myna.core import Capabilities, TranscriptionError
from myna.server import qualcomm_npu_probe as probe
from myna.testbed.adapter import Candidate, runtime_versions
from myna.testbed.parakeet import ParakeetAdapter, _ParakeetOnnx
from myna.testbed.qualcomm_npu.engine import NpuAbsent, NpuError, ParakeetNpu, close_quietly

_log = logging.getLogger(__name__)

# Where a pause may cut a region, and where one without a pause is cut: 2 s
# short of the window, for the retries' 0.3 s pads and a late tick.
ARM_S = 10.0
FORCE_CUT_S = 18.0


class NpuUnusable(Exception):
    """The NPU failed a check or a run; the message says why."""


class QualcommNpuParakeetAdapter(ParakeetAdapter):
    def __init__(
        self,
        model_dir: str,
        runtime_dir: str | Path,
        *,
        model_factory: Callable[[str, Path], Any] = ParakeetNpu,
        device_check: Callable[[], str | None] = probe.device_unusable_because,
        files_check: Callable[[Path, Path], str | None] = probe.files_unusable_because,
        known_answer: Callable[[Any], str | None] = probe.known_answer_wrong_because,
        verified: bool = False,
        stream_arm_s: float = ARM_S,
        stream_force_cut_s: float = FORCE_CUT_S,
        **streaming: Any,
    ) -> None:
        if stream_force_cut_s > FORCE_CUT_S:
            _log.info("the NPU's window lowers the force cut to %g s", FORCE_CUT_S)
        super().__init__(
            model_dir,
            stream_arm_s=min(stream_arm_s, ARM_S),
            stream_force_cut_s=min(stream_force_cut_s, FORCE_CUT_S),
            **streaming,
        )
        self._batch_arm_s = ARM_S
        self._batch_force_cut_s = FORCE_CUT_S
        self._batch_window_cap_s = FORCE_CUT_S + 5.0
        self._npu_model_dir = model_dir
        self._runtime_dir = Path(runtime_dir)
        self._model_factory = model_factory
        self._device_check = device_check
        self._files_check = files_check
        self._known_answer = known_answer
        # `--device auto` has just run the same checks.
        self._verified = verified
        self._unusable: str | None = None

    @property
    def candidate(self) -> Candidate:
        return replace(super().candidate, engine="qualcomm-npu")

    def capabilities(self) -> Capabilities:
        runtime = {
            **runtime_versions(
                ("onnxruntime", "onnxruntime"), ("onnxruntime_qnn", "onnxruntime-qnn")
            ),
            "execution_provider": "QNNExecutionProvider",
            "device": "npu",
        }
        return replace(super().capabilities(), runtime=runtime)

    def _build(self, model_dir: str) -> _ParakeetOnnx:
        if self._unusable is not None:
            raise NpuUnusable(self._unusable)
        reason = self._device_check() or self._files_check(Path(model_dir), self._runtime_dir)
        if reason is not None:
            self._refuse(reason)
        try:
            model = self._model_factory(model_dir, self._runtime_dir)
        except NpuError as exc:
            self._refuse_after(exc)
        if not self._verified:
            try:
                wrong = self._known_answer(model)
            except NpuError as exc:
                close_quietly(model)
                self._refuse_after(exc)
            if wrong is not None:
                close_quietly(model)
                self._refuse(wrong)
            self._verified = True
        built: _ParakeetOnnx = model
        return built

    def _refuse(self, reason: str) -> NoReturn:
        self._unusable = probe.unusable_message(reason)
        raise NpuUnusable(self._unusable)

    def _refuse_after(self, exc: NpuError) -> NoReturn:
        self._latch(exc)
        raise NpuUnusable(self._unusable) from exc

    def _latch(self, exc: NpuError) -> None:
        _log.error("the NPU engine stopped: %s", exc)
        if isinstance(exc, NpuAbsent):
            self._unusable = probe.unusable_message(str(exc))
            return
        reason = probe.after_error(exc)
        probe.remember_stop(reason)
        self._unusable = probe.unusable_message(f"{reason}, or choose another engine")

    async def _failed(self, exc: Exception) -> TranscriptionError:
        if isinstance(exc, NpuError):
            if self._unusable is None:
                self._latch(exc)
            await self.unload()
            exc = NpuUnusable(self._unusable)
        if isinstance(exc, NpuUnusable):
            return TranscriptionError(code="inference_failed", message=str(exc))
        return await super()._failed(exc)

    async def verify(self) -> None:
        """Check the NPU, then close the model the check loaded: the first
        session loads its own. The server calls this at start. Logs a failure
        rather than raising it."""
        try:
            # Under the lock and never published: a session meanwhile waits,
            # then loads a model of its own.
            async with self._model_lock:
                if not self._verified:
                    model = await asyncio.to_thread(self._build, self._npu_model_dir)
                    await asyncio.to_thread(close_quietly, model)
        except NpuUnusable as exc:
            _log.error("%s", exc)
        except Exception:
            _log.exception("the NPU engine failed to load; the next session tries again")
        else:
            _log.info("the Qualcomm NPU passed its checks")

    async def unload(self) -> None:
        """Close the NPU's sessions (idle unload). Idempotent."""
        async with self._model_lock:
            model, self._model = self._model, None
        if model is not None:
            await asyncio.to_thread(close_quietly, model)
        await super().unload()
