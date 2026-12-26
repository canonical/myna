"""No dictated text reaches a log line, stdout or stderr, whatever the engine."""

from __future__ import annotations

import logging
from pathlib import Path
from typing import Any

import numpy as np
import pytest
from test_timed_words import (
    RATE,
    _FakeEncoder,
    _FakeNemotronModel,
    _FakeParakeetModel,
    _FakeWhisperInfo,
    _FakeWhisperModel,
    _FakeWhisperSeg,
    _FakeWhisperWord,
    _run_ie115_over_socket,
)

from myna.testbed.funasr import FunasrAdapter
from myna.testbed.indicconformer import IndicConformerAdapter
from myna.testbed.nemotron import NemotronAdapter
from myna.testbed.parakeet import ParakeetAdapter
from myna.testbed.streaming.strategies import Word
from myna.testbed.whisper import FasterWhisperAdapter

FIRST, SECOND = "zebramarmalade7731", "quokkafandango4482"
SENTINELS = (FIRST, SECOND)


class _ParakeetModel(_FakeParakeetModel):
    def transcribe_words(self, samples: np.ndarray, *_args: Any, **_kwargs: Any) -> list[Word]:
        dur = len(samples) / RATE
        if dur < 0.2:
            return []
        return [Word(f" {FIRST}", 0.1, min(0.5, dur)), Word(f" {SECOND}", min(0.6, dur), dur)]


class _WhisperModel(_FakeWhisperModel):
    def transcribe(self, samples: np.ndarray, **kwargs: Any) -> tuple[list[Any], Any]:
        dur = len(samples) / RATE
        words = [
            _FakeWhisperWord(f" {FIRST}", 0.1, min(0.5, dur)),
            _FakeWhisperWord(f" {SECOND}", min(0.6, dur), min(1.0, dur)),
        ]
        seg = _FakeWhisperSeg(f" {FIRST} {SECOND}", 0.0, min(1.0, dur), words, [1, 2])
        return [seg], _FakeWhisperInfo()


class _NemotronModel(_FakeNemotronModel):
    def __init__(self) -> None:
        super().__init__()
        self.pieces = [f"▁{FIRST}", f"▁{SECOND}", "<blank>"]
        self.encoder = _FakeEncoder()


class _IndicModel:
    def transcribe_words(self, samples: np.ndarray, offset: float) -> list[Word]:
        dur = len(samples) / RATE
        if dur < 0.2:
            return []
        return [
            Word(FIRST, offset + 0.1, offset + min(0.5, dur)),
            Word(SECOND, offset + 0.6, offset + dur),
        ]


def _adapter(name: str, streaming: bool, monkeypatch: pytest.MonkeyPatch) -> Any:
    if name == "parakeet":
        adapter = ParakeetAdapter(streaming=streaming)
        adapter._model = _ParakeetModel()
    elif name == "whisper":
        adapter = FasterWhisperAdapter(streaming=streaming)
        adapter._model = _WhisperModel()
    elif name == "nemotron":
        adapter = NemotronAdapter(streaming=streaming)
        adapter._model = _NemotronModel()
    elif name == "indic":
        adapter = IndicConformerAdapter(streaming=streaming)
        adapter._model = _IndicModel()
    else:
        adapter = FunasrAdapter(streaming=streaming)
        adapter._model = object()

        async def _noop() -> None:
            pass

        monkeypatch.setattr(adapter, "_warm_up", _noop)
        monkeypatch.setattr(
            adapter, "_decode", lambda samples, _kw, _lang: (f"<|en|>{FIRST} {SECOND}", 0.9)
        )
        monkeypatch.setattr("myna.testbed.funasr._speech_span", lambda s: s)
    return adapter


@pytest.mark.asyncio
@pytest.mark.parametrize("streaming", [False, True])
@pytest.mark.parametrize("engine", ["parakeet", "whisper", "nemotron", "indic", "funasr"])
async def test_no_engine_logs_what_was_dictated(
    engine: str,
    streaming: bool,
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    caplog: pytest.LogCaptureFixture,
    capfd: pytest.CaptureFixture[str],
) -> None:
    caplog.set_level(logging.INFO)
    caplog.set_level(logging.DEBUG, logger="myna")
    adapter = _adapter(engine, streaming, monkeypatch)
    frames = await _run_ie115_over_socket(adapter, tmp_path, granularity="word")
    spoken = " ".join(str(f) for f in frames)
    assert any(s in spoken for s in SENTINELS), "the session never carried the phrase"
    out = capfd.readouterr()
    leaked = [r.getMessage() for r in caplog.records] + [out.out, out.err]
    leaked += [r.exc_text or "" for r in caplog.records]
    hits = [line for line in leaked if any(s in line for s in SENTINELS)]
    assert hits == []
