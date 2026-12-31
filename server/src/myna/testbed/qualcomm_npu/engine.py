"""Parakeet's encoder and decoder_joint on a Snapdragon X's Hexagon NPU.

ONNX Runtime's QNN provider (the ``onnxruntime-qnn`` package) runs both models
in fp16. The NPU takes fixed shapes only, so the encoder always gets one full
window (the features zero-padded, the true length beside them) and the
decoder_joint one frame and one token a call. Only the log-mel front end and
the decode loop run on the CPU.

Nothing may fall back to the CPU, and ONNX Runtime would in two places: a node
QNN refuses (``session.disable_cpu_ep_fallback`` makes that a load error) and
its Python layer, which rebuilds a session on the CPU after a failed run
(``disable_fallback``).
"""

from __future__ import annotations

import atexit
import contextlib
import gc
import os
import threading
from pathlib import Path
from typing import Any, cast

import numpy as np
from numpy.typing import NDArray

from myna.core.zones import zone as _zone
from myna.server.qualcomm_npu_probe import ENCODER_FILE, JOINT_FILE
from myna.testbed.keyword_acoustic import tdt_log_likelihood
from myna.testbed.keyword_bias import KeywordBias
from myna.testbed.parakeet import (
    _DISPLAY_ONLY,
    _FINISHING,
    _JOINT_OUTPUTS,
    PARAKEET_RATE,
    _Abandoned,
    _Encoded,
    _JointBuffers,
    _ParakeetOnnx,
    quietest_middle,
)

# The preprocessor's hop: a clip of n hops has n + 1 frames.
_HOP = PARAKEET_RATE // 100

_State = tuple[NDArray[np.float32], NDArray[np.float32]]


class NpuError(RuntimeError):
    """The NPU runtime refused to load or run a model."""


class NpuAbsent(NpuError):
    """Nothing here can reach the NPU, and nothing has tried to."""


def _npu_devices(ort: Any, qnn: Any, runtime_dir: Path) -> list[Any]:
    """The NPU as ONNX Runtime sees it, registering the provider on first use."""
    # FastRPC reads this when the DSP first asks for a file.
    os.environ["DSP_LIBRARY_PATH"] = f"{runtime_dir / 'dsp'};{Path(qnn.__file__).parent}"

    def found() -> list[Any]:
        return [
            d
            for d in ort.get_ep_devices()
            if d.ep_name == qnn.EP_NAME and d.device.type == ort.OrtHardwareDeviceType.NPU
        ]

    if not found():
        ort.register_execution_provider_library(qnn.EP_NAME, qnn.get_library_path())
    return found()


def npu_session(path: Path, runtime_dir: Path, config: dict[str, str] | None = None) -> Any:
    """A session that runs ``path`` on the NPU or not at all. ``config`` adds
    session settings (the converter's, ``convert``)."""
    try:
        import onnxruntime as ort
        import onnxruntime_qnn as qnn
    except ImportError as exc:
        raise NpuAbsent(f"onnxruntime-qnn is not installed ({exc})") from exc

    try:
        devices = _npu_devices(ort, qnn, runtime_dir)
        if not devices:
            raise NpuAbsent("ONNX Runtime's QNN provider finds no NPU")
        options = ort.SessionOptions()
        options.log_severity_level = 3
        options.intra_op_num_threads = 1
        options.add_session_config_entry("session.disable_cpu_ep_fallback", "1")
        for key, value in (config or {}).items():
            options.add_session_config_entry(key, value)
        profile_dir = (
            os.environ.get("MYNA_PROFILE_DIR") if os.environ.get("MYNA_ORT_PROFILE") else None
        )
        if profile_dir:
            options.enable_profiling = True
            options.profile_file_prefix = os.path.join(profile_dir, f"ort-{path.stem}")
        options.add_provider_for_devices(
            devices[:1],
            {
                "backend_path": qnn.get_qnn_htp_path(),
                "enable_htp_fp16_precision": "1",
                "htp_performance_mode": "burst",
            },
        )
        session = ort.InferenceSession(str(path), options)
        session.disable_fallback()
    except NpuError:
        raise
    except Exception as exc:
        raise NpuError(f"{path.name} did not load: {exc}") from exc
    return session


def _preprocessor(model_dir: str) -> Any:
    import onnxruntime as ort

    options = ort.SessionOptions()
    options.log_severity_level = 3
    options.intra_op_num_threads = options.inter_op_num_threads = 1
    return ort.InferenceSession(
        os.path.join(model_dir, "nemo128.onnx"), options, providers=["CPUExecutionProvider"]
    )


class ParakeetNpu(_ParakeetOnnx):
    """`_ParakeetOnnx`'s decode over two NPU sessions."""

    def __init__(self, model_dir: str, runtime_dir: Path) -> None:
        # Not super().__init__: it builds the CPU and CUDA sessions.
        self.device = "npu"
        self.gpu_unavailable = False
        self._preprocessor = _preprocessor(model_dir)
        # One NPU context per process: sessions take turns.
        self._npu = threading.Lock()
        # The decoder_joint first: it is small, and a refusal costs less.
        self._decoder_joint = npu_session(Path(model_dir) / JOINT_FILE, runtime_dir)
        try:
            self._encoder = npu_session(Path(model_dir) / ENCODER_FILE, runtime_dir)
        except NpuError:
            self._decoder_joint = None
            raise
        self.frames = int(self._encoder.get_inputs()[0].shape[-1])
        self.max_samples = (self.frames - 1) * _HOP
        self._prepare_decode(model_dir)
        # A process that just ends closes its sessions in no set order.
        atexit.register(self.close)

    def close(self) -> None:
        """Give the NPU back, the larger encoder first. Idempotent. The kernel may
        log "unmmap pt ... ERROR" as the last session goes: see
        server/.kb/inference-packaging.md."""
        atexit.unregister(self.close)
        with self._npu:
            for name in ("_encoder", "_decoder_joint"):
                session = getattr(self, name)
                if session is not None and session.get_session_options().enable_profiling:
                    session.end_profiling()
                del session
                setattr(self, name, None)
                gc.collect()

    def _run(self, session: str, outputs: list[str], feeds: dict[str, Any]) -> list[Any]:
        with self._npu:
            model = getattr(self, session)
            if model is None:
                raise NpuError("the NPU engine is closed")
            try:
                return cast(list[Any], model.run(outputs, feeds))
            except Exception as exc:
                raise NpuError(f"a run failed: {exc}") from exc

    def transcribe(
        self, samples: NDArray[np.float32], *, bias: KeywordBias | None = None
    ) -> tuple[list[str], list[float]]:
        """`_ParakeetOnnx.transcribe`; audio longer than the window (a retry's
        wide pads) is cut at its quietest point and decoded in parts."""
        if len(samples) <= self.max_samples:
            return super().transcribe(samples, bias=bias)
        cut = quietest_middle(samples)
        head, tail = (self.transcribe(part, bias=bias) for part in (samples[:cut], samples[cut:]))
        shift = cut / PARAKEET_RATE
        return head[0] + tail[0], head[1] + [t + shift for t in tail[1]]

    def _run_encoder(
        self, features: NDArray[np.float32], features_lens: NDArray[np.int64]
    ) -> _Encoded:
        """One full window on the NPU. A display decode whose utterance has
        ended is dropped before or after the run, never during it: a run
        cannot be taken back from the NPU."""
        window = np.zeros((*features.shape[:-1], self.frames), dtype=np.float32)
        window[..., : features.shape[-1]] = features
        self._abandon_if_finished()
        encoded = self._run(
            "_encoder",
            ["outputs", "encoded_lengths"],
            {"audio_signal": window, "length": features_lens},
        )
        self._abandon_if_finished()
        return cast(_Encoded, tuple(encoded))

    @staticmethod
    def _abandon_if_finished() -> None:
        finishing = getattr(_FINISHING, "signal", None)
        if finishing is not None and getattr(_DISPLAY_ONLY, "on", False) and finishing.is_set():
            raise _Abandoned

    def _joint(
        self, frame: NDArray[np.float32], token: int, state: _State
    ) -> tuple[NDArray[np.float32], _State]:
        """The logits for ``frame`` [1024] after ``token``, and the state it leaves."""
        logits, state_1, state_2 = self._run(
            "_decoder_joint",
            _JOINT_OUTPUTS,
            {
                "encoder_outputs": frame.reshape(1, -1, 1),
                "targets": np.array([[token]], dtype=np.int32),
                "input_states_1": state[0],
                "input_states_2": state[1],
            },
        )
        return logits.reshape(-1), (state_1, state_2)

    def _decode_step(
        self, buffers: _JointBuffers, prev_token: int, encoder_step: NDArray[np.float32]
    ) -> NDArray[np.float32]:
        with _zone("joint"):
            logits, state = self._joint(encoder_step, prev_token, buffers.state_in)
        buffers.logits[...] = logits
        buffers.state_out[0][...], buffers.state_out[1][...] = state
        return buffers.logits

    def _decoder_state(self, prefix: list[int]) -> _State:
        zero = np.zeros((2, 1, 640), dtype=np.float32)
        state: _State = (zero, zero.copy())
        silence = np.zeros(1024, dtype=np.float32)
        for token in prefix:
            _, state = self._joint(silence, token, state)
        return state

    def _tdt_score(
        self, window: NDArray[np.float32], context: int, labels: list[int], state: _State
    ) -> float:
        """`_ParakeetOnnx._tdt_score`, one call for each cell of the grid."""
        targets = [context, *labels]
        frames = np.ascontiguousarray(window[0].T)
        grid = np.empty((len(frames), len(targets), self._joint_out_width), dtype=np.float32)
        for u, token in enumerate(targets):
            after = state
            for t, frame in enumerate(frames):
                grid[t, u], after = self._joint(frame, token, state)
            state = after
        return tdt_log_likelihood(grid, labels, self._vocab_size, self._blank_idx)


def close_quietly(model: Any) -> None:
    with contextlib.suppress(Exception):
        model.close()
