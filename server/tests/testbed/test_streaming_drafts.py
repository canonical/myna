"""Drafts decode from the last frozen word, not from the window's start.

A draft is display text only: committed text is decoded once per region and
never reads one. What these tests pin is that the display still reads as the
whole uncommitted span, with no word lost or doubled where the frozen head
meets the decode that continues it, and that no draft decodes more than the
settled head leaves it.
"""

from __future__ import annotations

import pytest

np = pytest.importorskip("numpy", reason="adapter extras not installed")

from myna.core import Disposition, PcmChunk, TranscriptionFinal
from myna.core.audio import AudioFormat
from myna.testbed.harness import StreamingTelemetry
from myna.testbed.streaming.drafts import DRAFT_CONTEXT_S, DRAFT_LAG_S, REFRESH_EVERY, Drafts
from myna.testbed.streaming.loop import run_streaming_loop
from myna.testbed.streaming.strategies import Hypothesis, SilenceCut, Word
from myna.testbed.streaming.window import RollingWindow

FORMAT = AudioFormat(sample_rate_hz=16_000, channels=1, sample_width_bytes=2)


def _word(i: float, text: str | None = None) -> Word:
    return Word(f" {text or f'w{int(i)}'}", i, i + 0.9)


def test_a_window_with_nothing_frozen_is_decoded_whole():
    drafts = Drafts()
    window = RollingWindow(65.0, 1.0)

    assert drafts.first_sample(window) is None


def test_words_that_settled_join_the_head_and_the_rest_stay_open():
    drafts = Drafts(lag=2.0, context=1.0)

    shown = drafts.stitch([_word(i) for i in range(8)], end=8.0)

    assert [w.text for w in shown] == [f" w{i}" for i in range(8)]
    assert drafts.frozen[-1].text == " w5"  # ended 5.9 <= 8.0 - 2.0
    assert drafts.freeze_at == pytest.approx(5.9)


def test_the_next_draft_starts_the_context_before_the_frozen_head():
    drafts = Drafts(lag=2.0, context=1.0)
    drafts.stitch([_word(i) for i in range(8)], end=8.0)
    window = RollingWindow(65.0, 1.0)
    window.fill(b"\x00\x00" * 16_000 * 10)

    first = drafts.first_sample(window)

    # Anywhere in the second before to half a second after the context's edge.
    assert round((4.9 - 1.0) * 16_000) <= first <= round((4.9 + 0.5) * 16_000)


def test_the_next_draft_starts_in_the_quietest_place_near_the_context_edge():
    drafts = Drafts(lag=2.0, context=1.0)
    drafts.stitch([_word(i) for i in range(8)], end=8.0)
    rng = np.random.default_rng(1)
    loud = (rng.uniform(-0.5, 0.5, 16_000 * 10) * 32767).astype(np.int16)
    loud[round(4.2 * 16_000) : round(4.3 * 16_000)] = 0  # a pause
    window = RollingWindow(65.0, 1.0)
    window.fill(loud.tobytes())

    first = drafts.first_sample(window)

    assert round(4.2 * 16_000) <= first <= round(4.3 * 16_000)


def test_a_continuing_decode_adds_what_follows_the_head_without_doubling_a_word():
    drafts = Drafts(lag=2.0, context=2.0)
    drafts.stitch([_word(i) for i in range(8)], end=8.0)

    # Decoded from 3.9 s: it hears w4 and w5 again, then goes on.
    again = [_word(4), _word(5), _word(6), _word(7), _word(8), _word(9)]
    shown = drafts.stitch(again, end=9.5)

    assert [w.text for w in shown] == [f" w{i}" for i in range(10)]


def test_a_frozen_word_placed_a_frame_late_is_not_shown_twice():
    drafts = Drafts(lag=2.0, context=2.0)
    drafts.stitch([_word(i) for i in range(8)], end=8.0)

    late = Word(" w5", 6.0, 7.0)  # w5 again, its midpoint past the head's end
    shown = drafts.stitch([late, _word(7), _word(8)], end=9.0)

    assert [w.text for w in shown].count(" w5") == 1


def test_a_cut_forgets_the_head():
    drafts = Drafts(lag=2.0, context=1.0)
    drafts.stitch([_word(i) for i in range(8)], end=8.0)

    drafts.reset()

    assert drafts.frozen == []
    assert drafts.first_sample(RollingWindow(65.0, 1.0)) is None


def _decode(samples, offset):
    first = int(np.ceil(offset - 1e-9))
    last = int(np.floor(offset + len(samples) / 16_000 + 1e-9))
    return Hypothesis(words=[_word(k) for k in range(first, last)])


async def _session(seconds: float, draft_tail: bool = True):
    rng = np.random.default_rng(3)

    async def audio():
        for _ in range(int(seconds / 0.5)):
            noise = rng.uniform(-0.3, 0.3, 8000)
            yield PcmChunk(data=(noise * 32767).astype(np.int16).tobytes(), format=FORMAT)

    events = []

    async def emit(event):
        events.append(event)

    telemetry = StreamingTelemetry()
    await run_streaming_loop(
        audio(),
        emit,
        _decode,
        SilenceCut(),
        cadence_seconds=1.0,
        window_cap_seconds=65.0,
        partial_cadence_seconds=0.5,
        partial_budget=0.0,
        telemetry=telemetry,
        draft_tail=draft_tail,
    )
    return events, telemetry


@pytest.mark.asyncio
async def test_a_draft_decodes_a_bounded_span_however_long_the_window_grows():
    _, telemetry = await _session(14.0)

    spans = [s.window_seconds for s in telemetry.samples if s.kind == "partial"]
    # The head freezes once a word has settled; from then on a draft covers the
    # context, the lag and the growth since the last tick, except the refresh
    # that reads the whole window every REFRESH_EVERY drafts.
    bounded = [s for s in spans if s < DRAFT_CONTEXT_S + DRAFT_LAG_S + 2.5]
    assert len(spans) > 20
    assert len(bounded) >= len(spans) * (REFRESH_EVERY - 1) / REFRESH_EVERY - 4


@pytest.mark.asyncio
async def test_the_display_still_reads_the_whole_span_in_order():
    events, _ = await _session(14.0)

    shown = [
        e.text
        for e in events
        if isinstance(e, TranscriptionFinal) and e.disposition == Disposition.UNSTABLE
    ]
    words = shown[-1].split()
    assert words == [f"w{i}" for i in range(len(words))]
    assert len(words) >= 12


def test_every_few_drafts_the_whole_window_is_decoded_and_replaces_the_head():
    drafts = Drafts(lag=2.0, context=1.0)
    window = RollingWindow(65.0, 1.0)
    window.fill(b"\x00\x00" * 16_000 * 10)
    drafts.stitch([_word(i) for i in range(8)], end=8.0)
    starts = [drafts.first_sample(window) for _ in range(REFRESH_EVERY)]

    assert [s is None for s in starts] == [False] * (REFRESH_EVERY - 1) + [True]

    # The refresh read w5 differently: what it says replaces the frozen head.
    redone = [_word(i, "w5x" if i == 5 else None) for i in range(10)]
    shown = drafts.stitch(redone, end=10.0)

    assert " w5x" in [w.text for w in shown]
    assert [w.text for w in shown].count(" w5") == 0


@pytest.mark.asyncio
async def test_without_the_option_every_draft_decodes_the_whole_window():
    _, telemetry = await _session(14.0, draft_tail=False)

    spans = [s.window_seconds for s in telemetry.samples if s.kind == "partial"]
    assert max(spans) > 12.0
