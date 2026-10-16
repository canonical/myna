"""Whisper's log-mel features for one 30 s window of the NPU encoder.

OpenAI Whisper's front end, computed by faster-whisper's FeatureExtractor.
The audio is zero-padded to 30 s before the STFT, as OpenAI's transcribe
does, so the rest of a short window reads as silence. The NPU takes the
features as bfloat16.
"""

from __future__ import annotations

from functools import cache
from typing import TYPE_CHECKING

import numpy as np
from numpy.typing import NDArray

if TYPE_CHECKING:
    from faster_whisper.feature_extractor import FeatureExtractor

N_SAMPLES = 480_000  # 30 s at 16 kHz: one encoder window
N_MELS = 128
N_FRAMES = 3000


@cache
def _extractor() -> FeatureExtractor:
    from faster_whisper.feature_extractor import FeatureExtractor

    return FeatureExtractor(feature_size=N_MELS)


def bf16_bits(values: NDArray[np.float32]) -> NDArray[np.uint16]:
    """float32 to bfloat16 bit patterns, rounding to nearest even."""
    bits = np.ascontiguousarray(values, np.float32).view(np.uint32).astype(np.uint64)
    return ((bits + 0x7FFF + ((bits >> 16) & 1)) >> 16).astype(np.uint16)


def log_mel(samples: NDArray[np.float32]) -> NDArray[np.uint16]:
    """At most 30 s of 16 kHz float32 samples -> bf16 bits, [N_MELS, N_FRAMES]."""
    x = np.asarray(samples, np.float32)[:N_SAMPLES]
    features = _extractor()(np.pad(x, (0, N_SAMPLES - len(x))), padding=0)
    return bf16_bits(features)
