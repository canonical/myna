"""The NPU engine's log-mel front end: OpenAI Whisper's features as bf16."""

from __future__ import annotations

import hashlib
import sys
import types

import numpy as np
import pytest
from _amd_npu_fakes import fake_features

from myna.testbed.amd_npu import frontend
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


@pytest.fixture
def whisper():
    """faster-whisper's real feature extractor (the whisper extra)."""
    pytest.importorskip("faster_whisper", reason="install with: uv sync --extra whisper")


def test_the_extractor_is_whispers_128_mel_one(monkeypatch):
    made = []
    module = types.ModuleType("faster_whisper.feature_extractor")
    module.FeatureExtractor = lambda **kwargs: made.append(kwargs) or "extractor"
    monkeypatch.setitem(sys.modules, "faster_whisper", types.ModuleType("faster_whisper"))
    monkeypatch.setitem(sys.modules, "faster_whisper.feature_extractor", module)
    monkeypatch.setattr(frontend, "_extractor", frontend._extractor.__wrapped__)
    assert frontend._extractor() == "extractor"
    assert made == [{"feature_size": 128}]


def test_audio_is_zero_padded_to_thirty_seconds_before_the_stft(monkeypatch):
    """The fake asserts one 30 s waveform and no extra padding."""
    fake_features(monkeypatch)
    x = np.linspace(-1, 1, 3 * RATE, dtype=np.float32)
    values = _as_float(log_mel(x)).ravel()
    assert (values[: 3 * RATE] == _as_float(bf16_bits(x))).all()
    assert (values[3 * RATE :] == 0).all()


def test_a_window_is_128_mels_by_3000_frames_of_bf16(whisper):
    mel = log_mel(_tone(440, 2))
    assert mel.shape == (N_MELS, N_FRAMES)
    assert mel.dtype == np.uint16


def test_silence_sits_on_the_floor(whisper):
    """log10 of the 1e-10 floor is -10, normalised to (-10 + 4) / 4."""
    assert (_as_float(log_mel(np.zeros(RATE, np.float32))) == -1.5).all()


def test_dynamic_range_is_eight_decades_below_the_window_peak(whisper):
    values = _as_float(log_mel(_tone(440, 3)))
    assert values.max() - values.min() == pytest.approx(2.0, abs=0.02)


def test_the_rest_of_a_short_window_reads_as_silence(whisper):
    """Zero-padded audio, not zero-padded features: past the speech every
    frame sits on the window's floor, eight decades below its peak."""
    values = _as_float(log_mel(_tone(440, 3)))
    assert (values[:, 400:] == values.min()).all()
    assert values.min() < -0.5


def test_a_tone_lights_the_mel_bin_its_fft_bin_feeds(whisper):
    from faster_whisper.feature_extractor import FeatureExtractor

    filters = FeatureExtractor.get_mel_filters(RATE, 400, N_MELS)
    values = _as_float(log_mel(_tone(1000, 30)))
    fft_bin = 25  # 1 kHz in 40 Hz bins
    assert int(np.argmax(values[:, 100:2900].mean(axis=1))) == int(np.argmax(filters[:, fft_bin]))


def test_samples_of_any_float_width_give_the_same_window(whisper):
    x = _tone(440, 2)
    assert (log_mel(x.astype(np.float64)) == log_mel(x)).all()


def test_only_thirty_seconds_are_heard(whisper):
    x = _tone(300, 31)
    assert (log_mel(x) == log_mel(x[:N_SAMPLES])).all()


def test_the_front_end_matches_its_validated_output(whisper):
    """Pins the tensor whose decode measured 3.14% WER on the English goldens:
    padding, window, filterbank and clamp all feed this digest."""
    rng = np.random.default_rng(7)
    x = (_tone(220, 12) + 0.01 * rng.standard_normal(12 * RATE)).astype(np.float32)
    digest = hashlib.sha256(log_mel(x).tobytes()).hexdigest()
    assert digest == "55a4d29177746e01668c0b606d63095116b0d5d44dda89d3abab7c6fb4c75a5a"
