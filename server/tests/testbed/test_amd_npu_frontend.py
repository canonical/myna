"""The NPU engine's log-mel front end: FastFlowLM's features on numpy."""

from __future__ import annotations

import hashlib

import numpy as np
import pytest

from myna.testbed.amd_npu.frontend import N_FRAMES, N_MELS, N_SAMPLES, bf16_bits, log_mel

RATE = 16_000


def _tone(hz: float, seconds: float) -> np.ndarray:
    t = np.arange(round(seconds * RATE)) / RATE
    return (0.3 * np.sin(2 * np.pi * hz * t)).astype(np.float32)


def _as_float(bits: np.ndarray) -> np.ndarray:
    return (bits.astype(np.uint32) << 16).view(np.float32)


def test_bf16_rounds_to_nearest_even():
    words = np.array([0x3F800000, 0x3F808000, 0x3F818000, 0x3F80FFFF, 0xBFC00000], np.uint32)
    assert bf16_bits(words.view(np.float32)).tolist() == [0x3F80, 0x3F80, 0x3F82, 0x3F81, 0xBFC0]
    assert bf16_bits(np.array([1.0, -1.5])).tolist() == [0x3F80, 0xBFC0]  # float64 in


def test_a_window_is_128_mels_by_3000_frames_of_bf16():
    mel = log_mel(_tone(440, 2))
    assert mel.shape == (N_MELS, N_FRAMES) and mel.dtype == np.uint16


def test_silence_sits_on_the_floor():
    """log10 of the 1e-10 floor is -10, normalised to (-10 + 4) / 4."""
    assert (_as_float(log_mel(np.zeros(RATE, np.float32))) == -1.5).all()


def test_dynamic_range_is_eight_decades_below_the_window_peak():
    values = _as_float(log_mel(_tone(440, 3)))
    assert values.max() - values.min() == pytest.approx(2.0, abs=0.02)


def test_a_tone_lights_the_mel_bin_its_fft_bin_feeds():
    from myna.testbed.amd_npu._mel_tables import MEL_COUNT, MEL_START, MEL_WEIGHTS

    values = _as_float(log_mel(_tone(1000, 30)))
    offsets = np.concatenate([[0], np.cumsum(MEL_COUNT)])
    fft_bin = 25  # 1 kHz in 40 Hz bins
    weight = [
        MEL_WEIGHTS[offsets[m] + fft_bin - start] if start <= fft_bin < start + count else 0.0
        for m, (start, count) in enumerate(zip(MEL_START, MEL_COUNT, strict=True))
    ]
    assert int(np.argmax(values[:, 100:2900].mean(axis=1))) == int(np.argmax(weight))


def test_samples_of_any_float_width_give_the_same_window():
    x = _tone(440, 2)
    assert (log_mel(x.astype(np.float64)) == log_mel(x)).all()


def test_a_full_window_reflects_its_own_end():
    """At exactly 30 s the right padding reflects audio, not zeros."""
    rng = np.random.default_rng(3)
    x = (0.1 * rng.standard_normal(N_SAMPLES)).astype(np.float32)
    digest = hashlib.sha256(log_mel(x).tobytes()).hexdigest()
    assert digest == "b89cadd93a5752b85ab194eaba2194bec4811d4f9b058c4c876a9afb816214af"


def test_only_thirty_seconds_are_heard():
    x = _tone(300, 31)
    assert (log_mel(x) == log_mel(x[:N_SAMPLES])).all()


def test_the_front_end_matches_its_validated_output():
    """Pins the tensor whose decode measured 3.0% WER on the English goldens:
    padding, window, filterbank and clamp all feed this digest."""
    rng = np.random.default_rng(7)
    x = (_tone(220, 12) + 0.01 * rng.standard_normal(12 * RATE)).astype(np.float32)
    digest = hashlib.sha256(log_mel(x).tobytes()).hexdigest()
    assert digest == "4632fb1977aac512566207a464286a881a0e481d46d94532f0c466e5c6cba70f"
