"""Rolling-window bounds independent of committed text (audio review A3).

Retention and every decode input must stay within ``window_cap_seconds``
whatever the decoder says: long silence with an empty decoder, a repeated
hypothesis, no stable prefix, words that only arrive late. Forced boundaries
must not lose, duplicate or mis-time a word. The window is observed through
its byte buffer and the decode inputs, so these tests do not depend on the
loop's internal bookkeeping.
"""

from __future__ import annotations

import asyncio
from collections.abc import Callable

import pytest

np = pytest.importorskip("numpy", reason="adapter extras not installed")

from myna.core import Disposition, PcmChunk, TranscriptionFinal, TranscriptionProgress
from myna.core.audio import AudioFormat
from myna.testbed.harness import StreamingTelemetry
from myna.testbed.streaming import loop as loop_module
from myna.testbed.streaming.strategies import (
    Cut,
    Hypothesis,
    LocalAgreement,
    SilenceCut,
    Word,
)

RATE = 16_000
FORMAT = AudioFormat(sample_rate_hz=RATE, channels=1, sample_width_bytes=2)


def _ramp(first: int, n: int) -> np.ndarray:
    """PCM whose value encodes its absolute sample index, so a decode input
    can prove it starts where its offset says."""
    return (((np.arange(first, first + n, dtype=np.int64) * 7) % 20_000) - 10_000).astype(np.int16)


async def _audio(seconds: float, chunk_seconds: float, *, ramp: bool = True):
    total = round(seconds * RATE)
    step = round(chunk_seconds * RATE)
    for first in range(0, total, step):
        n = min(step, total - first)
        data = _ramp(first, n) if ramp else np.zeros(n, dtype=np.int16)
        yield PcmChunk(data=data.tobytes(), format=FORMAT)


class _Decoder:
    """Records every decode input and answers from a word timeline.

    A word is recognised when its start lies inside the decoded audio; its end
    is clipped to the end of that audio, like a model that hears only part of
    a word straddling the window edge."""

    def __init__(
        self,
        timeline: Callable[[int], list[Word]] = lambda _call: [],
        *,
        ramp: bool = True,
    ) -> None:
        self._timeline = timeline
        self._ramp = ramp
        self.inputs: list[tuple[int, int]] = []

    def __call__(self, samples: np.ndarray, offset: float) -> Hypothesis:
        first = round(offset * RATE)
        assert abs(offset * RATE - first) < 1e-6, f"offset {offset} is not on a sample"
        if self._ramp and len(samples):
            got = np.round(samples[[0, -1]] * 32768).astype(np.int64).tolist()
            want = _ramp(first, len(samples))[[0, -1]].astype(np.int64).tolist()
            assert got == want, f"decode input at {offset} s is misaligned: {got} != {want}"
        self.inputs.append((first, len(samples)))
        end = offset + len(samples) / RATE
        return Hypothesis(
            words=[
                Word(w.text, w.start, min(w.end, end))
                for w in self._timeline(len(self.inputs))
                if offset <= w.start < end
            ]
        )

    @property
    def largest_input(self) -> int:
        return max(n for _, n in self.inputs)


class _TrackedBuffer(bytearray):
    def __init__(self, high_water: list[int]) -> None:
        super().__init__()
        self._high_water = high_water

    def _note(self) -> None:
        self._high_water[0] = max(self._high_water[0], len(self))

    def extend(self, data) -> None:
        super().extend(data)
        self._note()

    def __iadd__(self, data):
        result = super().__iadd__(data)
        self._note()
        return result


@pytest.fixture
def retained(monkeypatch) -> list[int]:
    """High-water mark of the window's raw PCM buffer, in bytes."""
    high_water = [0]
    base = loop_module.RollingWindow

    class _Spy(base):
        def __init__(self, *args, **kwargs) -> None:
            super().__init__(*args, **kwargs)
            self._buf = _TrackedBuffer(high_water)

    monkeypatch.setattr(loop_module, "RollingWindow", _Spy)
    return high_water


async def _run(
    audio, decoder, strategy, *, cap: float, overlap: float = 1.0, cadence: float = 1.0, **kwargs
):
    events: list[object] = []

    async def emit(event: object) -> None:
        events.append(event)

    transcript = await loop_module.run_streaming_loop(
        audio,
        emit,
        decoder,
        strategy,
        cadence_seconds=cadence,
        window_cap_seconds=cap,
        overlap_seconds=overlap,
        **kwargs,
    )
    return events, transcript


def _committed(events) -> list[str]:
    return [
        e.text
        for e in events
        if isinstance(e, TranscriptionFinal) and e.disposition == Disposition.COMMITTED
    ]


def _spaced(seconds: float, durations=(0.3, 0.45, 0.9, 0.2), gap: float = 0.25) -> list[Word]:
    """Words of varied length back to back, labelled in order, so some of them
    straddle any cut."""
    words, t, k = [], 0.1, 0
    while t < seconds:
        duration = durations[k % len(durations)]
        words.append(Word(f" w{k}", round(t, 4), round(t + duration, 4)))
        t += duration + gap
        k += 1
    return words


def _labels(n: int) -> list[str]:
    return [f"w{k}" for k in range(n)]


def _progress(events) -> int:
    return sum(isinstance(e, TranscriptionProgress) for e in events)


async def _speech_audio(plan, chunk_seconds: float | None = 1.0):
    """(seconds, speech) segments: noise the VAD arms on, or digital silence.
    ``speech`` may be an RMS level instead of True (0.05).
    ``chunk_seconds=None`` appends each segment whole."""
    rng = np.random.default_rng(3)
    parts = []
    for seconds, speech in plan:
        n = round(seconds * RATE)
        if speech:
            level = 0.05 if speech is True else speech
            noise = rng.standard_normal(n)
            parts.append(
                (noise * (level / np.sqrt(np.mean(noise * noise))) * 32767).astype(np.int16)
            )
        else:
            parts.append(np.zeros(n, np.int16))
    if chunk_seconds is None:
        for part in parts:
            yield PcmChunk(data=part.tobytes(), format=FORMAT)
        return
    pcm = np.concatenate(parts)
    step = round(chunk_seconds * RATE)
    for first in range(0, len(pcm), step):
        yield PcmChunk(data=pcm[first : first + step].tobytes(), format=FORMAT)


# ---------------------------------------------------------------------------
# Retention bounds that text output cannot defeat
# ---------------------------------------------------------------------------


@pytest.mark.asyncio
async def test_long_silence_with_an_empty_decoder_stays_within_the_cap(retained):
    decoder = _Decoder(ramp=False)
    _, transcript = await _run(_audio(120.0, 0.1, ramp=False), decoder, LocalAgreement(), cap=5.0)

    assert transcript == ""
    assert decoder.largest_input <= 5 * RATE
    assert retained[0] <= 5 * RATE * 2


@pytest.mark.asyncio
async def test_large_silent_chunks_cannot_push_a_chunked_decode_past_the_cap(retained):
    decoder = _Decoder(ramp=False)
    _, transcript = await _run(_audio(300.0, 25.0, ramp=False), decoder, SilenceCut(), cap=65.0)

    assert transcript == ""
    assert decoder.largest_input <= 65 * RATE
    assert retained[0] <= 65 * RATE * 2


@pytest.mark.asyncio
async def test_a_chunked_strategy_is_bounded_by_the_cap_not_only_its_force_cut(retained):
    decoder = _Decoder(ramp=False)
    await _run(_audio(90.0, 0.1, ramp=False), decoder, SilenceCut(force_cut_seconds=60.0), cap=12.0)

    assert decoder.largest_input <= 12 * RATE
    assert retained[0] <= 12 * RATE * 2


@pytest.mark.asyncio
async def test_a_repeated_hypothesis_cannot_pin_the_window(retained):
    class _Repeating(_Decoder):
        def __call__(self, samples, offset):
            super().__call__(samples, offset)
            return Hypothesis(words=[Word(" hello", offset + 0.2, offset + 0.6)])

    decoder = _Repeating()
    events, transcript = await _run(_audio(60.0, 0.1), decoder, LocalAgreement(), cap=5.0)

    assert transcript == "hello"
    assert _committed(events) == ["hello"]
    assert decoder.largest_input <= 5 * RATE
    assert retained[0] <= 5 * RATE * 2


@pytest.mark.asyncio
async def test_no_stable_prefix_still_commits_every_word_exactly_once(retained):
    """Timestamps jitter by 0.4 s between passes, past AGREE_DRIFT_S, so local
    agreement never commits: only forced boundaries and the tail do."""
    seconds = 40.0

    def jittered(call: int) -> list[Word]:
        shift = 0.2 if call % 2 else -0.2
        return [Word(f" w{p}", p + 0.25 + shift, p + 0.65 + shift) for p in range(int(seconds))]

    decoder = _Decoder(jittered)
    _, transcript = await _run(_audio(seconds, 0.1), decoder, LocalAgreement(), cap=5.0)

    assert transcript.split() == _labels(int(seconds))
    assert decoder.largest_input <= 5 * RATE
    assert retained[0] <= 5 * RATE * 2


@pytest.mark.asyncio
async def test_words_arriving_after_a_long_silence_are_committed_once(retained):
    late = [Word(f" w{k}", 60.2 + k, 60.6 + k) for k in range(3)]
    decoder = _Decoder(lambda _call: late)
    _, transcript = await _run(_audio(64.0, 0.1), decoder, LocalAgreement(), cap=5.0)

    assert transcript.split() == _labels(3)
    assert decoder.largest_input <= 5 * RATE
    assert retained[0] <= 5 * RATE * 2


@pytest.mark.asyncio
@pytest.mark.parametrize("seconds", [20.0, 80.0, 320.0])
async def test_raw_audio_retention_plateaus_as_the_utterance_grows(retained, seconds):
    decoder = _Decoder(ramp=False)
    await _run(_audio(seconds, 1.0, ramp=False), decoder, LocalAgreement(), cap=5.0)

    assert retained[0] == 5 * RATE * 2


# ---------------------------------------------------------------------------
# Forced boundaries: every word once, sample-exact offsets
# ---------------------------------------------------------------------------


def _strategies():
    return [
        pytest.param(LocalAgreement, id="local-agreement"),
        pytest.param(lambda: SilenceCut(force_cut_seconds=600.0), id="silence-cut"),
    ]


@pytest.mark.asyncio
@pytest.mark.parametrize("make_strategy", _strategies())
@pytest.mark.parametrize("chunk_seconds", [0.1, 3.7, 31.0])
async def test_forced_cuts_preserve_every_word_exactly_once(retained, make_strategy, chunk_seconds):
    """No cadence tick fires, so every commit comes from a forced boundary or
    the tail. Words longer than the overlap and words straddling a cut both
    survive, in order, once."""
    seconds = 31.0
    timeline = _spaced(seconds - 0.5)
    decoder = _Decoder(lambda _call: timeline)
    events, transcript = await _run(
        _audio(seconds, chunk_seconds), decoder, make_strategy(), cap=5.0, cadence=1_000.0
    )

    assert transcript.split() == _labels(len(timeline))
    assert "".join(_committed(events)) == transcript
    assert decoder.largest_input <= 5 * RATE
    assert retained[0] <= 5 * RATE * 2
    assert len(decoder.inputs) > 5, "expected several forced boundaries"


@pytest.mark.asyncio
async def test_a_window_filled_exactly_to_the_cap_is_decoded_whole():
    decoder = _Decoder()
    await _run(_audio(5.0, 1.0), decoder, LocalAgreement(), cap=5.0, cadence=1_000.0)

    assert decoder.inputs == [(0, 5 * RATE)]


@pytest.mark.asyncio
async def test_the_cut_waits_for_audio_that_would_overflow_the_window():
    decoder = _Decoder()
    await _run(_audio(10.0, 5.0), decoder, LocalAgreement(), cap=5.0, cadence=1_000.0)

    # Cut at 5 s keeps 1 s; the second chunk fills [4, 9); cut at 9 keeps
    # [8, 9); the last second lands and the tail decodes [8, 10).
    assert decoder.inputs == [(0, 5 * RATE), (4 * RATE, 5 * RATE), (8 * RATE, 2 * RATE)]


@pytest.mark.asyncio
async def test_many_cuts_inside_one_large_append():
    timeline = _spaced(22.5)
    decoder = _Decoder(lambda _call: timeline)
    _, transcript = await _run(
        _audio(23.0, 23.0), decoder, LocalAgreement(), cap=5.0, cadence=1_000.0
    )

    assert decoder.inputs == [
        (0, 5 * RATE),
        (4 * RATE, 5 * RATE),
        (8 * RATE, 5 * RATE),
        (12 * RATE, 5 * RATE),
        (16 * RATE, 5 * RATE),
        (20 * RATE, 3 * RATE),
    ]
    assert transcript.split() == _labels(len(timeline))


@pytest.mark.asyncio
async def test_a_short_tail_after_a_cut_is_decoded_with_its_overlap():
    tail_word = Word(" w0", 5.02, 5.09)
    decoder = _Decoder(lambda _call: [tail_word])
    _, transcript = await _run(
        _audio(5.1, 5.1), decoder, LocalAgreement(), cap=5.0, cadence=1_000.0
    )

    assert decoder.inputs == [(0, 5 * RATE), (4 * RATE, round(1.1 * RATE))]
    assert transcript == "w0"


@pytest.mark.asyncio
async def test_a_short_tail_after_a_cut_is_decoded_even_without_overlap():
    """MIN_DECODE_S skips a whole utterance too short to bother with, never
    the unprocessed remainder a cut left behind."""
    tail_word = Word(" w0", 5.02, 5.09)
    decoder = _Decoder(lambda _call: [tail_word])
    _, transcript = await _run(
        _audio(5.1, 5.1), decoder, LocalAgreement(), cap=5.0, overlap=0.0, cadence=1_000.0
    )

    assert decoder.inputs == [(0, 5 * RATE), (5 * RATE, round(0.1 * RATE))]
    assert transcript == "w0"


@pytest.mark.asyncio
async def test_an_utterance_shorter_than_the_decode_floor_is_still_skipped():
    decoder = _Decoder()
    _, transcript = await _run(_audio(0.2, 0.1), decoder, LocalAgreement(), cap=5.0)

    assert decoder.inputs == []
    assert transcript == ""


@pytest.mark.asyncio
async def test_an_utterance_exactly_at_the_decode_floor_is_decoded():
    decoder = _Decoder()
    await _run(_audio(0.3, 0.1), decoder, LocalAgreement(), cap=5.0)

    assert decoder.inputs == [(0, round(0.3 * RATE))]


@pytest.mark.asyncio
async def test_a_chunked_cut_shorter_than_the_decode_floor_waits():
    """A cut less than MIN_DECODE_S past the window start is not taken; the
    next one that reaches the floor is."""
    decoder = _Decoder()
    await _run(
        _audio(1.0, 0.1),
        decoder,
        SilenceCut(force_cut_seconds=0.2),
        cap=5.0,
        overlap=0.0,
        cadence=1_000.0,
    )

    assert decoder.inputs == [(0, 4800), (4800, 4800), (9600, 4800), (14400, 1600)]


@pytest.mark.asyncio
async def test_a_forced_boundary_holds_back_only_what_the_next_window_redecodes():
    timeline = [Word(" a", 1.0, 1.4), Word(" b", 4.2, 4.8)]
    decoder = _Decoder(lambda _call: timeline)
    events, _ = await _run(_audio(6.0, 1.0), decoder, LocalAgreement(), cap=5.0, cadence=1_000.0)

    assert _committed(events) == ["a", " b"]


@pytest.mark.asyncio
async def test_a_chunked_strategy_still_hears_pauses_after_a_forced_boundary():
    """The pause arrives in the same append that forced the boundary, so the
    VAD must resume scanning exactly at the cut."""
    decoder = _Decoder(ramp=False)
    await _run(
        _speech_audio([(5.0, True), (1.0, False), (2.0, True)], chunk_seconds=None),
        decoder,
        SilenceCut(arm_seconds=0.5, force_cut_seconds=600.0),
        cap=5.0,
    )

    assert len(decoder.inputs) == 3, decoder.inputs
    assert decoder.inputs[0] == (0, 5 * RATE)
    first, n = decoder.inputs[1]
    assert first == 4 * RATE
    assert 5.5 * RATE <= first + n <= 6.0 * RATE


@pytest.mark.asyncio
async def test_a_quiet_re_decode_tick_reports_progress():
    events, _ = await _run(_audio(3.0, 1.0), _Decoder(), LocalAgreement(), cap=5.0)

    assert events == [TranscriptionProgress()] * 3


@pytest.mark.asyncio
async def test_an_empty_hypothesis_does_not_blank_the_display():
    decoder = _Decoder(lambda call: [Word(" a", 0.1, 0.3)] if call == 1 else [])
    events, _ = await _run(_audio(2.0, 1.0), decoder, LocalAgreement(), cap=5.0)

    assert events == [
        TranscriptionFinal(text="a", disposition=Disposition.UNSTABLE),
        TranscriptionProgress(),
    ]


@pytest.mark.asyncio
async def test_unchanged_unstable_text_is_emitted_once():
    class _TrailingWord(_Decoder):
        def __call__(self, samples, offset):
            super().__call__(samples, offset)
            end = offset + len(samples) / RATE
            return Hypothesis(words=[Word(" a", end - 0.3, end - 0.1)])

    events, _ = await _run(_audio(3.0, 1.0), _TrailingWord(), LocalAgreement(), cap=5.0)

    assert events == [
        TranscriptionFinal(text="a", disposition=Disposition.UNSTABLE),
        TranscriptionProgress(),
        TranscriptionProgress(),
        TranscriptionFinal(text="a", disposition=Disposition.COMMITTED, segment_index=0),
    ]


@pytest.mark.asyncio
async def test_chunked_partials_start_at_the_decode_floor_without_a_leading_space():
    telemetry = StreamingTelemetry()
    decoder = _Decoder(lambda _call: [Word(" a", 0.05, 0.15)])
    events, _ = await _run(
        _audio(0.9, 0.3),
        decoder,
        SilenceCut(force_cut_seconds=600.0),
        cap=5.0,
        partial_cadence_seconds=0.3,
        telemetry=telemetry,
    )

    assert [d.window_seconds for d in telemetry.samples if d.kind == "partial"] == [0.3, 0.6, 0.9]
    assert _committed(events) == ["a"]
    assert next(e.text for e in events if isinstance(e, TranscriptionFinal)) == "a"


@pytest.mark.asyncio
async def test_chunked_partials_go_to_the_display_decode_and_commits_do_not():
    shown = _Decoder(lambda _call: [Word(" shown", 0.05, 0.15)])
    committed = _Decoder(lambda _call: [Word(" a", 0.05, 0.15)])
    events, _ = await _run(
        _audio(0.9, 0.3),
        committed,
        SilenceCut(force_cut_seconds=600.0),
        cap=5.0,
        partial_cadence_seconds=0.3,
        display_decode=shown,
    )

    assert len(shown.inputs) == 3
    assert len(committed.inputs) == 1
    assert _committed(events) == ["a"]
    unstable = [e.text for e in events if isinstance(e, TranscriptionFinal)][:-1]
    assert unstable
    assert set(unstable) == {"shown"}


@pytest.mark.asyncio
async def test_an_empty_chunked_partial_reports_progress():
    events, _ = await _run(
        _audio(3.0, 1.0),
        _Decoder(),
        SilenceCut(force_cut_seconds=600.0),
        cap=5.0,
        partial_cadence_seconds=1.0,
    )

    assert events == [TranscriptionProgress()] * 3


# ---------------------------------------------------------------------------
# Liveness and telemetry around cuts
# ---------------------------------------------------------------------------


@pytest.mark.asyncio
async def test_a_chunk_that_takes_a_forced_boundary_skips_its_tick():
    decoder = _Decoder(ramp=False)
    events, _ = await _run(
        _audio(12.0, 1.0, ramp=False), decoder, SilenceCut(force_cut_seconds=600.0), cap=5.0
    )

    # Boundaries land on the 6th and 10th chunks; every other chunk ticks.
    assert len(decoder.inputs) == 3
    assert _progress(events) == 10


@pytest.mark.asyncio
async def test_a_chunked_strategy_ticks_on_its_cadence_not_on_every_chunk():
    decoder = _Decoder(ramp=False)
    events, _ = await _run(
        _audio(12.0, 0.5, ramp=False), decoder, SilenceCut(force_cut_seconds=600.0), cap=5.0
    )

    assert _progress(events) == 12


@pytest.mark.asyncio
async def test_a_chunk_that_takes_a_pause_cut_skips_its_tick():
    decoder = _Decoder(ramp=False)
    events, _ = await _run(
        _speech_audio([(16.0, True), (1.0, False), (4.0, True)]), decoder, SilenceCut(), cap=65.0
    )

    assert len(decoder.inputs) == 2
    assert _progress(events) == 20


@pytest.mark.asyncio
async def test_a_tick_that_commits_is_not_reported_as_quiet():
    decoder = _Decoder(lambda _call: [Word(" a", 0.0, 0.4)])
    events, _ = await _run(_audio(2.0, 1.0), decoder, LocalAgreement(), cap=5.0)

    assert [(type(e).__name__, getattr(e, "text", None)) for e in events] == [
        ("TranscriptionFinal", "a"),
        ("TranscriptionFinal", "a"),
    ]
    assert [e.disposition for e in events] == [Disposition.UNSTABLE, Disposition.COMMITTED]


@pytest.mark.asyncio
async def test_telemetry_records_every_decode_including_forced_boundaries():
    telemetry = StreamingTelemetry()
    await _run(_audio(6.0, 1.0), _Decoder(), LocalAgreement(), cap=5.0, telemetry=telemetry)

    assert [(d.kind, d.window_seconds) for d in telemetry.samples] == [
        ("tick", 1.0),
        ("tick", 2.0),
        ("tick", 3.0),
        ("tick", 4.0),
        ("tick", 5.0),
        ("commit", 5.0),
        ("tick", 2.0),
        ("commit", 2.0),
    ]
    assert all(0.0 <= d.wall_seconds < 60.0 for d in telemetry.samples)
    assert telemetry.audio_seconds_ingested == 6.0
    assert 0.0 <= telemetry.session_seconds < 60.0


@pytest.mark.asyncio
@pytest.mark.parametrize(
    ("tail", "partials"),
    [(None, [1.0, 2.0, 3.0, 4.0, 5.0, 3.0]), (2.0, [1.0, 2.0, 2.0, 2.0, 2.0, 2.0])],
)
async def test_telemetry_records_chunked_partials(tail, partials):
    telemetry = StreamingTelemetry()
    await _run(
        _audio(7.0, 1.0),
        _Decoder(),
        SilenceCut(force_cut_seconds=600.0),
        cap=5.0,
        partial_cadence_seconds=1.0,
        partial_tail_seconds=tail,
        telemetry=telemetry,
    )

    assert [d.window_seconds for d in telemetry.samples if d.kind == "partial"] == partials
    assert [d.window_seconds for d in telemetry.samples if d.kind == "commit"] == [5.0, 3.0]


@pytest.mark.asyncio
async def test_nothing_is_decoded_again_once_the_last_cut_covered_all_audio():
    decoder = _Decoder(ramp=False)
    await _run(_audio(60.0, 1.0, ramp=False), decoder, SilenceCut(), cap=65.0)

    assert decoder.inputs == [(0, 60 * RATE)]


@pytest.mark.asyncio
async def test_a_chunked_strategy_takes_every_pause_inside_one_append():
    rng = np.random.default_rng(3)

    def speech(seconds: float) -> np.ndarray:
        n = round(seconds * RATE)
        noise = rng.standard_normal(n)
        return (noise * (0.05 / np.sqrt(np.mean(noise * noise))) * 32767).astype(np.int16)

    pcm = np.concatenate(
        [
            speech(16.0),
            np.zeros(RATE, np.int16),
            speech(16.0),
            np.zeros(RATE, np.int16),
            speech(2.0),
        ]
    )

    async def one_append():
        yield PcmChunk(data=pcm.tobytes(), format=FORMAT)

    decoder = _Decoder(ramp=False)
    await _run(one_append(), decoder, SilenceCut(), cap=65.0)

    assert len(decoder.inputs) == 3, f"expected two pause cuts and a tail: {decoder.inputs}"
    assert decoder.largest_input <= 19 * RATE


# ---------------------------------------------------------------------------
# Batch: overlap only at forced cuts, deferred commits, bounded retention
# ---------------------------------------------------------------------------


def _pause_cut_plan():
    # Speech past the 30 s arm, a pause that cuts, then more speech.
    return [(30.4, True), (1.2, False), (4.0, True)]


@pytest.mark.asyncio
async def test_a_pause_cut_without_overlap_resumes_exactly_at_the_cut():
    decoder = _Decoder(ramp=False)
    await _run(
        _speech_audio(_pause_cut_plan(), chunk_seconds=0.1),
        decoder,
        SilenceCut(arm_seconds=30.0),
        cap=65.0,
        silence_cut_overlap=False,
    )

    assert len(decoder.inputs) == 2, decoder.inputs
    (first, n), (second, _) = decoder.inputs
    assert first == 0
    assert second == n


class _ScriptedCut(SilenceCut):
    """Cuts once at a fixed time with a scripted verification verdict."""

    def __init__(self, at: float, *, silent: bool) -> None:
        super().__init__(arm_seconds=30.0)
        self._at, self._silent, self._done = at, silent, False

    def observe(self, samples, window_start, window_end, *, offset=0):
        if self._done or window_end < self._at:
            return None
        self._done = True
        self.mark_cut(self._at)
        return Cut(self._at, forced=False, silent=self._silent)

    @property
    def heard_since_cut(self) -> bool:
        return True  # the scripted cut never feeds the VAD


@pytest.mark.asyncio
@pytest.mark.parametrize("silent", [True, False])
async def test_a_pause_cut_keeps_its_overlap_unless_verified_silent(silent):
    """Retiring without overlap is only safe in real silence: a word cannot
    straddle a cut the audio proves quiet. Any other cut keeps the overlap
    that lets a straddling word survive it."""
    decoder = _Decoder(ramp=False)
    await _run(
        _speech_audio([(35.0, True)], chunk_seconds=0.1),
        decoder,
        _ScriptedCut(31.0, silent=silent),
        cap=65.0,
        silence_cut_overlap=False,
    )

    assert len(decoder.inputs) == 2, decoder.inputs
    (first, n), (second, _) = decoder.inputs
    assert first == 0
    assert n == 31 * RATE
    assert second == (n if silent else n - RATE)


@pytest.mark.asyncio
async def test_a_forced_cut_keeps_its_overlap_when_pause_cuts_do_not():
    decoder = _Decoder()
    await _run(
        _audio(70.0, 1.0),
        decoder,
        SilenceCut(arm_seconds=30.0, force_cut_seconds=60.0),
        cap=65.0,
        silence_cut_overlap=False,
    )

    assert decoder.inputs == [(0, 60 * RATE), (59 * RATE, 11 * RATE)]


@pytest.mark.asyncio
async def test_a_word_repeated_across_a_pause_cut_without_overlap_is_kept():
    """No overlap audio means nothing to deduplicate: the same word after the
    pause is new speech."""
    timeline = [Word(" no", 29.5, 29.9), Word(" no", 31.8, 32.2)]
    decoder = _Decoder(lambda _call: timeline, ramp=False)
    _, transcript = await _run(
        _speech_audio(_pause_cut_plan(), chunk_seconds=0.1),
        decoder,
        SilenceCut(arm_seconds=30.0),
        cap=65.0,
        silence_cut_overlap=False,
    )

    assert len(decoder.inputs) == 2, decoder.inputs
    assert transcript.split() == ["no", "no"]


@pytest.mark.asyncio
async def test_on_commit_takes_the_committed_words_instead_of_the_wire():
    timeline = _spaced(69.0)
    decoder = _Decoder(lambda _call: timeline)
    commits: list[tuple[str, list[Word]]] = []

    async def on_commit(text: str, words: list[Word]) -> None:
        commits.append((text, words))

    events, transcript = await _run(
        _audio(70.0, 1.0),
        decoder,
        SilenceCut(arm_seconds=30.0, force_cut_seconds=60.0),
        cap=65.0,
        silence_cut_overlap=False,
        on_commit=on_commit,
    )

    assert not any(isinstance(e, TranscriptionFinal) for e in events)
    assert len(commits) == 2
    assert "".join(text for text, _ in commits) == transcript
    assert transcript.split() == _labels(len(timeline))
    for text, words in commits:
        assert "".join(w.text for w in words).strip() == text.strip()


@pytest.mark.asyncio
async def test_a_zero_utterance_floor_decodes_the_shortest_input():
    decoder = _Decoder()
    await _run(_audio(0.1, 0.1), decoder, SilenceCut(), cap=65.0, min_utterance_seconds=0.0)

    assert decoder.inputs == [(0, round(0.1 * RATE))]


@pytest.mark.asyncio
@pytest.mark.parametrize("seconds", [70.0, 250.0])
async def test_deferred_batch_bounds_retention_and_emits_only_progress(retained, seconds):
    from myna.testbed.streaming.batch import run_deferred_batch

    timeline = _spaced(seconds - 0.5)
    decoder = _Decoder(lambda _call: timeline)
    events: list[object] = []
    commits: list[str] = []

    async def emit(event: object) -> None:
        events.append(event)

    async def on_commit(text: str, _words: list[Word]) -> None:
        commits.append(text)

    await run_deferred_batch(_audio(seconds, 0.1), emit, decoder, on_commit)

    assert all(isinstance(e, TranscriptionProgress) for e in events)
    assert "".join(commits).split() == _labels(len(timeline))
    assert decoder.largest_input <= 65 * RATE
    assert retained[0] <= 65 * RATE * 2
    # Pause-free audio: every cut is forced at 60 s and re-decodes 1 s.
    starts = [first for first, _ in decoder.inputs]
    assert starts == [k * 59 * RATE for k in range(len(starts))]


@pytest.mark.asyncio
async def test_deferred_batch_does_not_cut_at_a_pause_before_thirty_seconds():
    from myna.testbed.streaming.batch import run_deferred_batch

    decoder = _Decoder(ramp=False)

    async def ignore(*_args) -> None:
        pass

    plan = [(20.0, True), (1.0, False), (20.0, True), (1.0, False), (5.0, True)]
    await run_deferred_batch(_speech_audio(plan, chunk_seconds=0.1), ignore, decoder, ignore)

    assert len(decoder.inputs) == 2, decoder.inputs
    first, n = decoder.inputs[0]
    assert first == 0
    assert 41 * RATE <= n <= 42 * RATE


@pytest.mark.asyncio
async def test_one_window_bounds_never_decode_past_thirty_seconds():
    from myna.testbed.streaming.batch import ONE_WINDOW, run_deferred_batch

    timeline = _spaced(69.5)
    decoder = _Decoder(lambda _call: timeline)
    commits: list[str] = []

    async def ignore(*_args) -> None:
        pass

    async def on_commit(text: str, _words: list[Word]) -> None:
        commits.append(text)

    await run_deferred_batch(_audio(70.0, 0.1), ignore, decoder, on_commit, bounds=ONE_WINDOW)

    assert "".join(commits).split() == _labels(len(timeline))
    assert decoder.largest_input <= 30 * RATE
    # Pause-free audio: every cut is forced and re-decodes the 1 s overlap.
    step = round((ONE_WINDOW.force_cut_seconds - 1) * RATE)
    assert [first for first, _ in decoder.inputs] == [k * step for k in range(3)]


@pytest.mark.asyncio
async def test_one_window_bounds_cut_at_the_first_pause_past_their_arm_point():
    from myna.testbed.streaming.batch import ONE_WINDOW, run_deferred_batch

    decoder = _Decoder(ramp=False)

    async def ignore(*_args) -> None:
        pass

    plan = [(15.0, True), (1.0, False), (6.0, True), (1.0, False), (5.0, True)]
    await run_deferred_batch(
        _speech_audio(plan, chunk_seconds=0.1), ignore, decoder, ignore, bounds=ONE_WINDOW
    )

    assert len(decoder.inputs) == 2, decoder.inputs
    first, n = decoder.inputs[0]
    assert first == 0
    assert 22 * RATE <= n <= 23 * RATE


# ---------------------------------------------------------------------------
# Forced cuts against a decoder that behaves like a model at an audio edge
# ---------------------------------------------------------------------------


class _EdgeDecoder(_Decoder):
    """A decoder that behaves like a real model at the end of its input.

    Words that start within ``omit_s`` of the input end are dropped unless the
    input reaches ``total`` (whisper often omits the last words of an
    utterance cut mid-sentence). A word straddling the input end keeps only
    the heard fraction of its text, at least one character. Every other call
    renders the words capitalised with a trailing comma, so a re-decode never
    reproduces the text it overlaps exactly. A word starting within ``deaf_s``
    of a later input's start is not heard at all."""

    def __init__(
        self, timeline: list[Word], total: float, *, omit_s: float = 0.6, deaf_s: float = 0.0
    ) -> None:
        super().__init__(ramp=False)
        self._words = timeline
        self._total = total
        self._omit = omit_s
        self._deaf = deaf_s

    def __call__(self, samples: np.ndarray, offset: float) -> Hypothesis:
        super().__call__(samples, offset)
        end = offset + len(samples) / RATE
        final = end >= self._total - 1e-9
        vary = len(self.inputs) % 2 == 0
        words = []
        for w in self._words:
            if not offset <= w.start < end or (offset and w.start < offset + self._deaf):
                continue
            text = w.text
            if w.end > end:
                heard = (end - w.start) / (w.end - w.start)
                text = text[: max(2, round(len(text) * heard))]
            elif not final and w.start >= end - self._omit:
                continue
            if vary:
                text = text[:1] + text[1:].capitalize() + ","
            words.append(Word(text, w.start, min(w.end, end)))
        return Hypothesis(words=words)


def _plain(transcript: str) -> list[str]:
    return [t.strip(",").lower() for t in transcript.split()]


def _batch_like(**kwargs):
    return {
        "cap": 65.0,
        "silence_cut_overlap": False,
        "cadence": 1_000.0,
        **kwargs,
    }


@pytest.mark.asyncio
@pytest.mark.parametrize("pause_overlap", [False, True], ids=["batch", "chunked"])
async def test_a_word_the_region_before_a_forced_cut_omitted_is_recovered(pause_overlap):
    timeline = [Word(" alpha", 58.0, 58.5), Word(" omega", 59.2, 59.7), Word(" beta", 65.0, 65.5)]
    decoder = _EdgeDecoder(timeline, total=70.0, omit_s=0.9)
    _, transcript = await _run(
        _audio(70.0, 1.0, ramp=False),
        decoder,
        SilenceCut(arm_seconds=30.0, force_cut_seconds=60.0),
        **_batch_like(silence_cut_overlap=pause_overlap),
    )

    assert decoder.inputs == [(0, 60 * RATE), (59 * RATE, 11 * RATE)]
    assert _plain(transcript) == ["alpha", "omega", "beta"]


@pytest.mark.asyncio
async def test_a_word_the_region_before_a_pause_cut_with_overlap_omitted_is_recovered():
    """A pause cut is not always in silence: the VAD can cut at a short gap
    the decode of the region before it misses a word in."""
    timeline = [Word(" alpha", 14.0, 14.5), Word(" omega", 15.9, 16.05), Word(" beta", 18.0, 18.5)]
    decoder = _EdgeDecoder(timeline, total=21.0, omit_s=0.9)
    _, transcript = await _run(
        _speech_audio([(16.0, True), (1.0, False), (4.0, True)], chunk_seconds=0.1),
        decoder,
        SilenceCut(),
        cap=65.0,
        cadence=1_000.0,
    )

    assert len(decoder.inputs) == 2
    assert _plain(transcript) == ["alpha", "omega", "beta"]


@pytest.mark.asyncio
async def test_the_last_word_of_an_utterance_that_ends_at_a_pause_cut_is_recovered():
    """Nothing is said after the cut, so the decode of the overlap is the only
    one that can hear a word the decode before the cut missed at its edge."""
    timeline = [Word(" alpha", 14.0, 14.5), Word(" omega", 15.9, 16.05)]
    decoder = _EdgeDecoder(timeline, total=17.0, omit_s=0.9)
    _, transcript = await _run(
        _speech_audio([(16.0, True), (1.0, False)], chunk_seconds=0.1),
        decoder,
        SilenceCut(),
        cap=65.0,
        cadence=1_000.0,
    )

    assert len(decoder.inputs) == 2
    assert _plain(transcript) == ["alpha", "omega"]


@pytest.mark.asyncio
async def test_a_pause_cut_commits_a_word_that_ends_before_its_last_half_second():
    """Holding it back for the next region, which starts 1 s before the cut,
    leaves it at that decode's edge where a model can miss it (parakeet
    long-form, "send me." + "I emphasized")."""
    timeline = [Word(" alpha", 14.0, 14.5), Word(" me", 15.9, 16.3)]
    decoder = _EdgeDecoder(timeline, total=21.0, omit_s=0.0, deaf_s=0.2)
    _, transcript = await _run(
        _speech_audio([(16.0, True), (1.0, False), (4.0, True)], chunk_seconds=0.1),
        decoder,
        SilenceCut(),
        cap=65.0,
        cadence=1_000.0,
    )

    assert [first for first, _ in decoder.inputs] == [0, round(15.77 * RATE)]
    assert _plain(transcript) == ["alpha", "me"]


@pytest.mark.asyncio
async def test_a_full_window_cut_by_a_chunked_strategy_keeps_its_overlap():
    decoder = _Decoder(ramp=False)
    await _run(
        _audio(30.0, 1.0, ramp=False),
        decoder,
        SilenceCut(force_cut_seconds=60.0),
        cap=12.0,
        silence_cut_overlap=False,
    )

    assert [first for first, _ in decoder.inputs] == [0, 11 * RATE, 22 * RATE]


@pytest.mark.asyncio
async def test_a_word_straddling_a_pause_cut_with_overlap_is_committed_once_and_whole():
    timeline = [Word(" alpha", 14.0, 14.5), Word(" concentration", 16.4, 17.1)]
    decoder = _EdgeDecoder(timeline, total=21.0)
    _, transcript = await _run(
        _speech_audio([(16.0, True), (1.0, False), (4.0, True)], chunk_seconds=0.1),
        decoder,
        SilenceCut(),
        cap=65.0,
        cadence=1_000.0,
    )

    assert len(decoder.inputs) == 2
    assert _plain(transcript) == ["alpha", "concentration"]


@pytest.mark.asyncio
async def test_a_word_straddling_a_forced_cut_is_committed_once_and_whole():
    timeline = [
        Word(" alpha", 58.0, 58.5),
        Word(" concentration", 59.6, 60.4),
        Word(" beta", 65.0, 65.5),
    ]
    decoder = _EdgeDecoder(timeline, total=70.0)
    events, transcript = await _run(
        _audio(70.0, 1.0, ramp=False),
        decoder,
        SilenceCut(arm_seconds=30.0, force_cut_seconds=60.0),
        **_batch_like(),
    )

    assert _plain(transcript) == ["alpha", "concentration", "beta"]
    assert "".join(_committed(events)) == transcript


def _short_words(seconds: float) -> list[Word]:
    """Words no longer than the tail guard, so one straddling a cut always
    starts inside the overlap the next region re-decodes."""
    return _spaced(seconds, durations=(0.3, 0.45, 0.2, 0.5), gap=0.2)


@pytest.mark.asyncio
@pytest.mark.parametrize("make_strategy", _strategies())
@pytest.mark.parametrize("chunk_seconds", [0.1, 3.7, 31.0])
async def test_forced_cuts_keep_every_word_once_against_an_edge_decoder(
    retained, make_strategy, chunk_seconds
):
    seconds = 31.0
    timeline = _short_words(seconds - 0.5)
    decoder = _EdgeDecoder(timeline, total=seconds)
    events, transcript = await _run(
        _audio(seconds, chunk_seconds, ramp=False),
        decoder,
        make_strategy(),
        cap=5.0,
        cadence=1_000.0,
    )

    assert _plain(transcript) == _labels(len(timeline))
    assert "".join(_committed(events)) == transcript
    assert decoder.largest_input <= 5 * RATE
    assert len(decoder.inputs) > 5, "expected several forced boundaries"


@pytest.mark.asyncio
async def test_deferred_batch_keeps_every_word_once_across_forced_cuts_of_an_edge_decoder():
    from myna.testbed.streaming.batch import run_deferred_batch

    seconds = 250.0
    timeline = _short_words(seconds - 0.5)
    decoder = _EdgeDecoder(timeline, total=seconds)
    commits: list[str] = []

    async def ignore(_event: object) -> None:
        pass

    async def on_commit(text: str, _words: list[Word]) -> None:
        commits.append(text)

    await run_deferred_batch(_audio(seconds, 0.1, ramp=False), ignore, decoder, on_commit)

    assert len(decoder.inputs) == 5
    assert _plain("".join(commits)) == _labels(len(timeline))


# ---------------------------------------------------------------------------
# A force cut no longer than the overlap still makes progress
# ---------------------------------------------------------------------------


@pytest.mark.asyncio
@pytest.mark.parametrize("force", [0.8, 1.0])
async def test_a_force_cut_within_the_overlap_never_re_cuts_without_progress(force):
    decoder = _Decoder()
    _, transcript = await asyncio.wait_for(
        _run(
            _audio(3.0, 0.1),
            decoder,
            SilenceCut(force_cut_seconds=force),
            cap=5.0,
            cadence=1_000.0,
        ),
        timeout=10.0,
    )

    assert transcript == ""
    assert len(decoder.inputs) <= 30
    ends = [first + n for first, n in decoder.inputs]
    assert ends == sorted(set(ends)), "a region was decoded twice"


# ---------------------------------------------------------------------------
# The VAD scans each sample once, not the whole window per append
# ---------------------------------------------------------------------------


class _ObservedCut(SilenceCut):
    def __init__(self, **kwargs) -> None:
        super().__init__(**kwargs)
        self.observed: list[int] = []

    def observe(self, samples, window_start, window_end, *, offset=0):
        self.observed.append(len(samples))
        return super().observe(samples, window_start, window_end, offset=offset)


@pytest.mark.asyncio
@pytest.mark.parametrize("overlap", [False, True])
async def test_a_chunked_strategy_observes_only_audio_it_has_not_scanned(overlap):
    strategy = _ObservedCut(arm_seconds=30.0, force_cut_seconds=60.0)
    plan = [(40.0, True), (1.0, False), (80.0, True), (3.0, False), (6.0, True)]
    await _run(
        _speech_audio(plan, chunk_seconds=0.1),
        _Decoder(ramp=False),
        strategy,
        cap=65.0,
        silence_cut_overlap=overlap,
    )

    frame = round(0.03 * RATE)
    assert len(strategy.observed) > 1000
    assert max(strategy.observed) <= round(0.1 * RATE) + frame


def _drive(strategy: SilenceCut, pcm: np.ndarray, chunk: int, suffix: bool, overlap: int):
    """Feed ``pcm`` like the loop: grow a window, cut where told, keep the
    overlap. Either the whole window or only the unscanned suffix is shown."""
    start, cuts = 0, []
    for end in range(chunk, len(pcm) + 1, chunk):
        skip = strategy.unscanned_offset(start / RATE) if suffix else 0
        window = pcm[start + skip : end].astype(np.float32) / 32768
        cut = strategy.observe(window, start / RATE, end / RATE, offset=skip)
        if cut is not None:
            cuts.append(round(cut.at * RATE))
            start = max(start, round(cut.at * RATE) - overlap)
    return cuts


@pytest.mark.parametrize("seed", range(6))
def test_observing_the_unscanned_suffix_cuts_exactly_where_the_whole_window_does(seed):
    rng = np.random.default_rng(seed)
    parts = []
    for _ in range(40):
        seconds = float(rng.choice([0.2, 0.4, 0.6, 1.1, 3.0, 9.0]))
        n = round(seconds * RATE)
        if rng.random() < 0.6:
            level = float(rng.choice([0.01, 0.05, 0.2]))
            parts.append((rng.standard_normal(n) * level * 32767).clip(-32768, 32767))
        else:
            parts.append(rng.standard_normal(n) * 3)
    pcm = np.concatenate(parts).astype(np.int16)
    chunk = int(rng.choice([160, 1600, 4800, 7777]))
    overlap = int(rng.choice([0, RATE]))

    def strategy() -> SilenceCut:
        return SilenceCut(arm_seconds=4.0, force_cut_seconds=20.0)

    whole = _drive(strategy(), pcm, chunk, suffix=False, overlap=overlap)
    assert len(whole) > 3
    assert _drive(strategy(), pcm, chunk, suffix=True, overlap=overlap) == whole


# ---------------------------------------------------------------------------
# Deferred batch: silence after the last pause is not decoded on its own
# ---------------------------------------------------------------------------


async def _batch_inputs(plan) -> list[tuple[int, int]]:
    from myna.testbed.streaming.batch import run_deferred_batch

    decoder = _Decoder(ramp=False)

    async def ignore(*_args) -> None:
        pass

    await run_deferred_batch(_speech_audio(plan, chunk_seconds=0.1), ignore, decoder, ignore)
    return decoder.inputs


@pytest.mark.asyncio
@pytest.mark.parametrize("tail", [0.4, 1.0, 3.0])
async def test_deferred_batch_does_not_decode_silence_left_after_a_pause_cut(tail):
    """Whisper and SenseVoice hallucinate on a region of pure silence ("Thank
    you.", "Yeah.", a repeat of the prompt)."""
    inputs = await _batch_inputs([(31.0, True), (0.6 + tail, False)])

    assert len(inputs) == 1, inputs
    assert inputs[0][0] == 0


@pytest.mark.asyncio
@pytest.mark.parametrize("level", [0.05, 0.01, 0.006])
async def test_deferred_batch_still_decodes_quiet_speech_after_a_pause_cut(level):
    inputs = await _batch_inputs([(31.0, True), (1.0, False), (0.5, level), (0.3, False)])

    assert len(inputs) == 2, inputs
    first, n = inputs[1]
    assert first == inputs[0][0] + inputs[0][1]
    assert first + n == round(32.8 * RATE)


@pytest.mark.asyncio
async def test_a_silent_tail_after_a_forced_cut_is_still_decoded_for_its_overlap():
    """The overlap may hold words the forced cut held back."""
    inputs = await _batch_inputs([(60.0, True), (2.0, False)])

    assert [first for first, _ in inputs] == [0, 59 * RATE]


class _Clock:
    """A fake wall clock the live source and the decoder both move."""

    def __init__(self) -> None:
        self.now = 0.0

    def perf_counter(self) -> float:
        return self.now


async def _live_audio(clock: _Clock, seconds: float, chunk_seconds: float = 0.5):
    total = round(seconds * RATE)
    step = round(chunk_seconds * RATE)
    for first in range(0, total, step):
        n = min(step, total - first)
        clock.now = max(clock.now, (first + n) / RATE)
        yield PcmChunk(data=np.zeros(n, dtype=np.int16).tobytes(), format=FORMAT)


def _slow_words(call: int) -> list[Word]:
    return [Word(f"w{i}", i * 0.5, i * 0.5 + 0.4) for i in range(400)]


async def _lag_of_a_slow_decoder(monkeypatch, behind: float) -> float:
    clock = _Clock()
    monkeypatch.setattr(loop_module, "time", clock)
    monkeypatch.setattr(loop_module, "BEHIND_S", behind)
    inner = _Decoder(_slow_words, ramp=False)

    def slow(samples: np.ndarray, offset: float) -> Hypothesis:
        clock.now += 0.8 * len(samples) / RATE  # 0.8 s of CPU per second of window
        return inner(samples, offset)

    async def emit(event: object) -> None:
        pass

    await loop_module.run_streaming_loop(
        _live_audio(clock, 120.0),
        emit,
        slow,
        LocalAgreement(),
        cadence_seconds=2.0,
        window_cap_seconds=30.0,
        overlap_seconds=1.0,
    )
    return clock.now - 120.0


@pytest.mark.asyncio
async def test_a_decoder_slower_than_the_audio_does_not_fall_further_behind(monkeypatch):
    shipped = loop_module.BEHIND_S
    assert await _lag_of_a_slow_decoder(monkeypatch, 1e9) > 60.0  # unbounded without the guard
    assert await _lag_of_a_slow_decoder(monkeypatch, shipped) < 20.0
