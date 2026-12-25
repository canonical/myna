"""The end of an utterance's audio, told to the decoder."""

from __future__ import annotations

import asyncio

import pytest

from myna.core import AudioFormat
from myna.core.finish import FinishSignal
from myna.core.transport_ws import _Ingress

FORMAT = AudioFormat(sample_rate_hz=16_000, channels=1, sample_width_bytes=2)


def test_a_hook_runs_when_the_signal_is_set_and_not_after_it_is_dropped():
    signal, calls = FinishSignal(), []
    with signal.on_set(lambda: calls.append("set")):
        assert not signal.is_set()
        signal.set()
    signal.set()
    assert calls == ["set"]


def test_a_hook_added_after_the_signal_runs_at_once():
    signal, calls = FinishSignal(), []
    signal.set()
    with signal.on_set(lambda: calls.append("late")):
        pass
    assert calls == ["late"]


@pytest.mark.asyncio
async def test_a_commit_sets_the_signal_of_its_utterance_and_the_next_one_starts_clear():
    ingress = _Ingress(FORMAT)
    first = ingress.finishing
    await ingress.put(b"\x00\x00" * 160)
    assert not first.is_set()
    await ingress.put_boundary()
    assert first.is_set()
    await asyncio.wait_for(ingress.get(), 1)
    await asyncio.wait_for(ingress.get(), 1)
    assert ingress.finishing is not first
    assert not ingress.finishing.is_set()


@pytest.mark.asyncio
async def test_the_end_of_the_stream_sets_the_signal():
    ingress = _Ingress(FORMAT)
    ingress.close()
    assert ingress.finishing.is_set()
