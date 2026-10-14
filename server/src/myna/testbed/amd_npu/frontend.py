"""Whisper's log-mel features as FastFlowLM computes them for its NPU weights.

A port of ``Whisper::_preprocess_audio`` (FastFlowLM v1.0.8,
src/common/whisper/modeling_whisper_audio.cpp) on numpy alone. It differs
from OpenAI's front end, and from faster-whisper's, in the window table, the
centre padding (edge-including on the left, 199 samples on the right) and in
taking the dynamic-range clamp over one 30 s window. FLM uses FFTW; numpy's
FFT gives the same bf16 tensor but for one bf16 step in about 0.02% of its
elements, which costs nothing measurable in accuracy.
"""

from __future__ import annotations

import numpy as np
from numpy.lib.stride_tricks import sliding_window_view
from numpy.typing import NDArray

from myna.testbed.amd_npu._mel_tables import HANN, MEL_COUNT, MEL_START, MEL_WEIGHTS

N_SAMPLES = 480_000  # 30 s at 16 kHz: one encoder window
N_MELS = 128
N_FRAMES = 3000
N_FFT = 400
HOP = 160

_HANN = np.array(HANN, np.float32)
_ROWS = tuple(
    (start, np.array(MEL_WEIGHTS[offset : offset + count], np.float32))
    for start, count, offset in zip(
        MEL_START, MEL_COUNT, np.concatenate([[0], np.cumsum(MEL_COUNT)[:-1]]), strict=True
    )
)


def bf16_bits(values: NDArray[np.float32]) -> NDArray[np.uint16]:
    """float32 to bfloat16 bit patterns, rounding to nearest even."""
    bits = np.ascontiguousarray(values, np.float32).view(np.uint32).astype(np.uint64)
    return ((bits + 0x7FFF + ((bits >> 16) & 1)) >> 16).astype(np.uint16)


def log_mel(samples: NDArray[np.float32]) -> NDArray[np.uint16]:
    """At most 30 s of 16 kHz float32 samples -> bf16 bits, [N_MELS, N_FRAMES]."""
    x = np.asarray(samples, np.float32)[:N_SAMPLES]
    x = np.pad(x, (0, N_SAMPLES - len(x)))
    padded = np.concatenate([x[N_FFT // 2 - 1 :: -1], x, x[-2 : -N_FFT // 2 - 1 : -1]])
    frames = sliding_window_view(padded, N_FFT)[::HOP][:N_FRAMES] * _HANN
    spectrum = np.fft.rfft(frames.astype(np.float64), axis=-1)
    real = spectrum.real.astype(np.float32)
    imag = spectrum.imag.astype(np.float32)
    power = real * real + imag * imag
    mel = np.empty((N_MELS, N_FRAMES), np.float32)
    for m, (start, weights) in enumerate(_ROWS):
        # FLM sums each mel bin in float32, in ascending FFT-bin order.
        acc = np.zeros(N_FRAMES, np.float32)
        for k, weight in enumerate(weights):
            acc += power[:, start + k] * weight
        mel[m] = acc
    log = np.log10(np.maximum(mel, np.float32(1e-10)).astype(np.float64)).astype(np.float32)
    log = np.maximum(log, log.max() - np.float32(8.0))
    return bf16_bits((log + np.float32(4.0)) / np.float32(4.0))
