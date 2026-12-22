"""Streaming Whisper never decodes a window that holds no speech."""

from __future__ import annotations

import pytest

pytest.importorskip("numpy", reason="adapter extras not installed")

from _silence import SilenceSource

from myna.core import SessionConfig
from myna.core.language import LanguageReport
from myna.testbed.whisper import WHISPER_FORMAT, FasterWhisperAdapter


async def test_streaming_silence_is_never_decoded(monkeypatch):
    adapter = FasterWhisperAdapter("tiny", streaming=True)
    decoded = []

    def drain(*args, **kwargs):
        decoded.append(args)
        raise AssertionError("a silent window was decoded")

    monkeypatch.setattr(adapter, "_drain", drain)
    events = []

    async def emit(event):
        events.append(event)

    source = SilenceSource(6.0)
    source.format = WHISPER_FORMAT
    await adapter._run_streaming_session(
        None,
        SessionConfig(audio_format=WHISPER_FORMAT, language="en"),
        source.chunks(),
        LanguageReport(emit),
    )

    assert not decoded
    done = [e for e in events if e.type == "transcription.done"]
    assert done
    assert done[0].text == ""
