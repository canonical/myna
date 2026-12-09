"""Interface tests for word timestamps across Parakeet, Whisper, and Nemotron
over the real Unix WebSocket IE115 transport (`diarization-timed-words`)."""

from __future__ import annotations

import json
from dataclasses import dataclass
from pathlib import Path
from typing import Any

import numpy as np
import pytest
from websockets.asyncio.client import unix_connect

from myna.core import AudioFormat, SessionConfig
from myna.core import wire_ie115 as w
from myna.core.transport_ws import serve_unix
from myna.testbed.funasr import FunasrAdapter
from myna.testbed.indicconformer import IndicConformerAdapter
from myna.testbed.nemotron import NemotronAdapter, Shape, timed_tokens_to_words
from myna.testbed.parakeet import ParakeetAdapter
from myna.testbed.streaming.strategies import Word
from myna.testbed.whisper import FasterWhisperAdapter

RATE = 16_000
DURATION_S = 2.0
PCM_2S = (np.zeros(int(DURATION_S * RATE), dtype=np.int16)).tobytes()


async def _run_ie115_over_socket(
    service: Any,
    tmp_path: Path,
    *,
    granularity: str | None,
) -> list[dict[str, Any]]:
    tmp_path.mkdir(parents=True, exist_ok=True)
    sock = tmp_path / "stt.sock"
    frames: list[dict[str, Any]] = []
    async with serve_unix(service, sock):
        async with unix_connect(str(sock)) as ws:
            cfg = SessionConfig(
                audio_format=AudioFormat(sample_rate_hz=RATE),
                timestamp_granularity=granularity,
            )
            await ws.send(
                json.dumps(
                    {
                        "type": w.SESSION_UPDATE,
                        "session": w.session_config_to_ie115(cfg),
                    }
                )
            )
            # Send audio in 4 chunks so streaming paths step.
            step = len(PCM_2S) // 4
            for i in range(0, len(PCM_2S), step):
                await ws.send(PCM_2S[i : i + step])
            await ws.send(json.dumps({"type": w.INPUT_AUDIO_COMMIT}))
            async for raw in ws:
                if not isinstance(raw, str):
                    continue
                frame = json.loads(raw)
                frames.append(frame)
                if frame.get("type") in (w.TRANSCRIPTION_COMPLETED, w.ERROR):
                    break
    return frames


def _assert_monotonic_inside(segments: list[dict[str, Any]], duration: float) -> None:
    assert segments, "expected non-empty timed segments"
    prev_start = 0.0
    for seg in segments:
        start = float(seg["start"])
        end = float(seg["end"])
        assert 0.0 <= start <= end <= duration + 1e-6, f"out of bounds: {seg}"
        assert start >= prev_start - 1e-6, f"non-monotonic: {seg} after {prev_start}"
        assert seg["text"].strip(), f"empty text in segment: {seg}"
        prev_start = start


# --- Fake models for fast hermetic socket tests -------------------------------


class _FakePressure:
    def begin_session(self) -> None:
        pass

    def observe_decode(self, _before: int, _after: int) -> None:
        return None


class _FakeParakeetModel:
    device = "cpu"
    gpu_unavailable = False
    pressure_monitor = _FakePressure()

    def keyword_bias(self, _keywords: tuple[str, ...]) -> None:
        return None

    def transcribe_words(
        self,
        samples: np.ndarray,
        _bias: Any = None,
        *,
        display: bool = False,
        on_lost: Any = None,
    ) -> list[Word]:
        dur = len(samples) / RATE
        if dur < 0.2:
            return []
        return [
            Word(" hello", 0.1, min(0.5, dur)),
            Word(" world", min(0.6, dur), min(1.0, dur)),
        ]


@dataclass
class _FakeWhisperWord:
    word: str
    start: float
    end: float
    probability: float = 0.9


@dataclass
class _FakeWhisperSeg:
    text: str
    start: float
    end: float
    words: list[_FakeWhisperWord]
    tokens: list[int]
    avg_logprob: float = -0.1


class _FakeWhisperInfo:
    language = "en"


class _FakeWhisperModel:
    def transcribe(self, samples: np.ndarray, **kwargs: Any) -> tuple[list[_FakeWhisperSeg], Any]:
        dur = len(samples) / RATE
        w1 = _FakeWhisperWord(" hello", 0.1, min(0.5, dur))
        w2 = _FakeWhisperWord(" world", min(0.6, dur), min(1.0, dur))
        seg = _FakeWhisperSeg(
            text=" hello world",
            start=0.0,
            end=min(1.0, dur),
            words=[w1, w2] if kwargs.get("word_timestamps") else [],
            tokens=[1, 2],
        )
        return [seg], _FakeWhisperInfo()


class _FakeEncoder:
    def run(self, _out: Any, _inp: dict[str, Any]) -> list[np.ndarray]:
        # 7 encoder frames, 4 features
        enc = np.zeros((1, 4, 7), dtype=np.float32)
        lengths = np.array([7], dtype=np.int64)
        return [enc, lengths]


class _FakeNemotronModel:
    def __init__(self) -> None:
        self.shape = Shape(chunk=56, pre_cache=0, features=4, hop=160, n_fft=400)
        self.pieces = ["▁hello", "▁world", "<blank>"]
        self.blank = 2
        self.cache_shapes: dict[str, list[int]] = {}
        self.state_width = 4
        self.prompts: dict[str, int] = {}
        self.prompt = None
        self.encoder = _FakeEncoder()
        self._step = 0

    def log_mel(self, samples: np.ndarray) -> np.ndarray:
        n = max(1, len(samples) // self.shape.hop)
        return np.zeros((self.shape.features, n), dtype=np.float32)

    def prompt_vector(self, _language: str | None) -> None:
        return None

    def joint_step(
        self, _frame: np.ndarray, _prev: int, state: tuple[np.ndarray, np.ndarray]
    ) -> tuple[np.ndarray, tuple[np.ndarray, np.ndarray]]:
        logits = np.full(3, -10.0, dtype=np.float32)
        if self._step == 0:
            logits[0] = 10.0  # "▁hello"
        elif self._step == 3:
            logits[1] = 10.0  # "▁world"
        else:
            logits[self.blank] = 10.0
        self._step += 1
        return logits, state


# --- Socket interface tests ---------------------------------------------------


@pytest.mark.asyncio
@pytest.mark.parametrize("streaming", [False, True])
async def test_parakeet_timed_words_over_ie115(tmp_path: Path, streaming: bool) -> None:
    adapter = ParakeetAdapter(streaming=streaming)
    adapter._model = _FakeParakeetModel()  # type: ignore[assignment]

    frames_off = await _run_ie115_over_socket(adapter, tmp_path / "off", granularity=None)
    for f in frames_off:
        assert "segments" not in f, f"dictation frame must omit segments: {f}"

    frames_on = await _run_ie115_over_socket(adapter, tmp_path / "on", granularity="word")
    deltas = [f for f in frames_on if f.get("type") == w.TRANSCRIPTION_DELTA]
    done = [f for f in frames_on if f.get("type") == w.TRANSCRIPTION_COMPLETED]
    assert deltas and done
    assert any(d.get("segments") for d in deltas)
    _assert_monotonic_inside(done[0]["segments"], DURATION_S)


@pytest.mark.asyncio
@pytest.mark.parametrize("streaming", [False, True])
async def test_whisper_timed_words_over_ie115(tmp_path: Path, streaming: bool) -> None:
    adapter = FasterWhisperAdapter(streaming=streaming)
    adapter._model = _FakeWhisperModel()

    frames_off = await _run_ie115_over_socket(adapter, tmp_path / "off", granularity=None)
    for f in frames_off:
        assert "segments" not in f, f"dictation frame must omit segments: {f}"

    frames_on = await _run_ie115_over_socket(adapter, tmp_path / "on", granularity="word")
    deltas = [f for f in frames_on if f.get("type") == w.TRANSCRIPTION_DELTA]
    done = [f for f in frames_on if f.get("type") == w.TRANSCRIPTION_COMPLETED]
    assert deltas and done
    assert any(d.get("segments") for d in deltas)
    _assert_monotonic_inside(done[0]["segments"], DURATION_S)


@pytest.mark.asyncio
@pytest.mark.parametrize("streaming", [False, True])
async def test_nemotron_timed_words_over_ie115(tmp_path: Path, streaming: bool) -> None:
    adapter_off = NemotronAdapter(streaming=streaming)
    adapter_off._model = _FakeNemotronModel()  # type: ignore[assignment]
    frames_off = await _run_ie115_over_socket(adapter_off, tmp_path / "off", granularity=None)
    for f in frames_off:
        assert "segments" not in f, f"dictation frame must omit segments: {f}"

    adapter_on = NemotronAdapter(streaming=streaming)
    adapter_on._model = _FakeNemotronModel()  # type: ignore[assignment]
    frames_on = await _run_ie115_over_socket(adapter_on, tmp_path / "on", granularity="word")
    deltas = [f for f in frames_on if f.get("type") == w.TRANSCRIPTION_DELTA]
    done = [f for f in frames_on if f.get("type") == w.TRANSCRIPTION_COMPLETED]
    assert deltas and done
    assert any(d.get("segments") for d in deltas)
    _assert_monotonic_inside(done[0]["segments"], DURATION_S)


def test_nemotron_timed_tokens_group_subwords_and_clamp() -> None:
    pieces = ["▁hel", "lo", "▁world", "▁<en-US>"]
    timed = [(0, 0.1, 0.2), (1, 0.2, 0.35), (2, 0.5, 0.7), (3, 1.9, 2.5)]
    words = timed_tokens_to_words(pieces, timed, max_time=1.0)
    assert [(w.text, round(w.start, 2), round(w.end, 2)) for w in words] == [
        ("hello", 0.1, 0.35),
        ("world", 0.5, 0.7),
    ]


class _FakeIndicModel:
    def transcribe_words(self, samples: np.ndarray, offset: float) -> list[Word]:
        dur = len(samples) / RATE
        if dur < 0.2:
            return []
        return [
            Word("namaste", offset + 0.1, offset + min(0.5, dur)),
            Word("duniya", offset + min(0.6, dur), offset + min(1.0, dur)),
        ]


@pytest.mark.asyncio
@pytest.mark.parametrize("streaming", [False, True])
async def test_indicconformer_timed_words_over_ie115(tmp_path: Path, streaming: bool) -> None:
    adapter = IndicConformerAdapter(streaming=streaming)
    adapter._model = _FakeIndicModel()  # type: ignore[assignment]

    frames_off = await _run_ie115_over_socket(adapter, tmp_path / "off", granularity=None)
    for f in frames_off:
        assert "segments" not in f

    frames_on = await _run_ie115_over_socket(adapter, tmp_path / "on", granularity="word")
    deltas = [f for f in frames_on if f.get("type") == w.TRANSCRIPTION_DELTA]
    done = [f for f in frames_on if f.get("type") == w.TRANSCRIPTION_COMPLETED]
    assert deltas and done
    assert any(d.get("segments") for d in deltas)
    _assert_monotonic_inside(done[0]["segments"], DURATION_S)


@pytest.mark.asyncio
@pytest.mark.parametrize("streaming", [False, True])
async def test_funasr_timed_words_over_ie115(
    tmp_path: Path, streaming: bool, monkeypatch: pytest.MonkeyPatch
) -> None:
    adapter = FunasrAdapter(streaming=streaming)
    adapter._model = object()

    async def _noop() -> None:
        pass

    monkeypatch.setattr(adapter, "_warm_up", _noop)
    monkeypatch.setattr(
        adapter,
        "_decode",
        lambda samples, _kw, _lang: ("<|en|><|NEUTRAL|><|Speech|><|woitn|>hello world", 0.9),
    )
    monkeypatch.setattr("myna.testbed.funasr._speech_span", lambda s: s)

    frames_off = await _run_ie115_over_socket(adapter, tmp_path / "off", granularity=None)
    for f in frames_off:
        assert "segments" not in f

    frames_on = await _run_ie115_over_socket(adapter, tmp_path / "on", granularity="word")
    deltas = [f for f in frames_on if f.get("type") == w.TRANSCRIPTION_DELTA]
    done = [f for f in frames_on if f.get("type") == w.TRANSCRIPTION_COMPLETED]
    assert deltas and done
    assert any(d.get("segments") for d in deltas)
    _assert_monotonic_inside(done[0]["segments"], DURATION_S)
