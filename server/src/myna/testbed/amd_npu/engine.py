"""ctypes binding to libmyna_npu_whisper.so (server/native/amd_npu_whisper).

The runtime directory is the ``amd-npu-runtime`` component's layout:
``lib/`` holds the shim and the AMD libraries it links, ``xclbins/<set>/``
the NPU kernels. ctypes releases the GIL for each call, so a decode thread
does not stall the event loop while the NPU works.
"""

from __future__ import annotations

import ctypes
import os
from collections.abc import Callable
from pathlib import Path
from typing import Any

import numpy as np
from numpy.typing import NDArray

from myna.testbed.amd_npu.frontend import N_FRAMES, N_MELS

SHIM = "libmyna_npu_whisper.so"
ABI_VERSION = 1
# libwhisper_npu reads its kernels from xclbins/<set>/, named after the model
# FastFlowLM published them for.
XCLBIN_SET = "Whisper-V3-Turbo-NPU2"
MAX_CONTEXT = 448
_ERR_LEN = 512
# libwhisper_npu keeps every encoder layer's dequantised weights by default:
# 1.3 GiB more memory (NPU buffers are system RAM on these laptops) for 0.17 s
# off the median finalize, same WER (82 goldens, 2026-12-09). Read when the
# model is built; an explicit setting wins.
_DEQUANT_CACHE = "WHISPER_CACHE_DEQUANT"


class NpuError(RuntimeError):
    """The NPU runtime refused a call; the message is the runtime's."""


def _bind(lib: Any) -> None:
    c, p, size, i = ctypes.c_char_p, ctypes.c_void_p, ctypes.c_size_t, ctypes.c_int
    lib.mnw_abi_version.argtypes, lib.mnw_abi_version.restype = [], i
    lib.mnw_flm_version.argtypes, lib.mnw_flm_version.restype = [], c
    lib.mnw_create.argtypes, lib.mnw_create.restype = [c, ctypes.POINTER(p), c, size], i
    lib.mnw_load.argtypes, lib.mnw_load.restype = [p, c, c, i, c, size], i
    lib.mnw_vocab_size.argtypes, lib.mnw_vocab_size.restype = [p], i
    lib.mnw_encode.argtypes, lib.mnw_encode.restype = [p, p, size, c, size], i
    lib.mnw_decode_step.argtypes, lib.mnw_decode_step.restype = [p, i, p, size, c, size], i
    lib.mnw_reset.argtypes, lib.mnw_reset.restype = [p, c, size], i
    lib.mnw_destroy.argtypes, lib.mnw_destroy.restype = [p], None


class NpuEngine:
    """One loaded Whisper model on NPU device 0. Not thread-safe."""

    def __init__(
        self,
        runtime_dir: Path,
        model_dir: Path,
        *,
        load_library: Callable[[str], Any] = ctypes.CDLL,
    ) -> None:
        xclbins = runtime_dir / "xclbins" / XCLBIN_SET
        if not xclbins.is_dir():
            raise NpuError(f"no NPU kernels at {xclbins}")
        try:
            lib = load_library(str(runtime_dir / "lib" / SHIM))
        except OSError as exc:
            raise NpuError(f"cannot load the NPU runtime: {exc}") from exc
        _bind(lib)
        if (abi := lib.mnw_abi_version()) != ABI_VERSION:
            raise NpuError(f"{SHIM} speaks ABI {abi}, this adapter {ABI_VERSION}")
        self._lib = lib
        self._err = ctypes.create_string_buffer(_ERR_LEN)
        self._handle = ctypes.c_void_p()
        self.flm_version = lib.mnw_flm_version().decode()
        os.environ.setdefault(_DEQUANT_CACHE, "0")
        self._check(
            lib.mnw_create(
                str(runtime_dir).encode(), ctypes.byref(self._handle), self._err, _ERR_LEN
            )
        )
        try:
            self._check(
                lib.mnw_load(
                    self._handle,
                    str(model_dir).encode(),
                    XCLBIN_SET.encode(),
                    MAX_CONTEXT,
                    self._err,
                    _ERR_LEN,
                )
            )
        except NpuError:
            self.close()
            raise
        self._logits = np.empty(lib.mnw_vocab_size(self._handle), np.float32)

    def _check(self, status: int) -> None:
        if status != 0:
            raise NpuError(self._err.value.decode(errors="replace") or "NPU call failed")

    def encode(self, mel: NDArray[np.uint16]) -> None:
        """Run the encoder on one window and reset the decoder."""
        bits = np.ascontiguousarray(mel, np.uint16)
        if bits.shape != (N_MELS, N_FRAMES):
            raise ValueError(f"mel must be {N_MELS}x{N_FRAMES}, got {bits.shape}")
        self._check(
            self._lib.mnw_encode(self._handle, bits.ctypes.data, bits.size, self._err, _ERR_LEN)
        )

    def step(self, token: int) -> NDArray[np.float32]:
        """Feed ``token``; the next position's logits, valid until the next call."""
        self._check(
            self._lib.mnw_decode_step(
                self._handle,
                token,
                self._logits.ctypes.data,
                self._logits.size,
                self._err,
                _ERR_LEN,
            )
        )
        return self._logits

    def reset(self) -> None:
        """Clear the decoder; the encoded window stays."""
        self._check(self._lib.mnw_reset(self._handle, self._err, _ERR_LEN))

    def close(self) -> None:
        """Free the model and its NPU buffers. Idempotent."""
        if self._handle:
            self._lib.mnw_destroy(self._handle)
            self._handle = ctypes.c_void_p()
