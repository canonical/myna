"""Emission-invariant harness (feature 008, T008).

Assertions I1-I7 from specs/008-progressive-emission/contracts/emission-semantics.md,
plus loop-level tests over `run_streaming_loop` with a scripted decode (no
model loads). Reused by every backend story (whisper, parakeet)
— the checker functions take any recorded event list.

Events here are the myna.core dataclasses (or TimedEvent-wrapped ones).
"""

from __future__ import annotations

import pytest

np = pytest.importorskip("numpy", reason="adapter extras not installed")

from myna.core import (
    Disposition,
    PcmChunk,
    TranscriptionDone,
    TranscriptionFinal,
)
from myna.core.audio import AudioFormat
from myna.testbed.harness import StreamingTelemetry
from myna.testbed.streaming import loop as loop_module
from myna.testbed.streaming.loop import PARTIAL_BUDGET, run_streaming_loop
from myna.testbed.streaming.strategies import Hypothesis, LocalAgreement, SilenceCut, Word
from myna.testbed.streaming.window import RollingWindow

FORMAT = AudioFormat(sample_rate_hz=16_000, channels=1, sample_width_bytes=2)


# ---------------------------------------------------------------------------
# Invariant checkers (I1-I5, I7) — reusable across backends
# ---------------------------------------------------------------------------


def _finals(events):
    return [e for e in events if isinstance(e, TranscriptionFinal)]


def _committed(events):
    return [e for e in _finals(events) if e.disposition == Disposition.COMMITTED]


def _unstable(events):
    return [e for e in _finals(events) if e.disposition == Disposition.UNSTABLE]


def assert_append_only_and_complete(events):
    """I1 (append-only, monotonic indices), I2 (final == concatenation),
    I5 (no unstable limbo at end-of-audio).

    I2 is **verbatim** concatenation: committed deltas carry their own
    (natural) whitespace and a consumer reconstructs the transcript by
    concatenating, never by joining with a separator — an injector that
    inserts each delta as it lands produces exactly the final text.
    """
    committed = _committed(events)
    indices = [e.segment_index for e in committed]
    assert indices == list(range(len(committed))), f"non-monotonic indices: {indices}"
    done = events[-1]
    assert isinstance(done, TranscriptionDone), "session must end with done"
    concat = "".join(e.text for e in committed if e.text)
    assert done.text == concat, (
        f"final transcript != verbatim concatenation of committed:\n  done:   {done.text!r}\n  concat: {concat!r}"
    )


def assert_unstable_wellformed(events):
    """I3: unstable deltas never carry a segment index (never injectable)."""
    for e in _unstable(events):
        assert e.segment_index is None, f"unstable carried segment_index: {e}"


def assert_commit_clears_unstable(events):
    """I4: a committed event invalidates the outstanding unstable text —
    the unstable text after a commit differs from the one before it."""
    last_unstable = None
    for e in _finals(events):
        if e.disposition == Disposition.COMMITTED:
            last_unstable = None
        else:
            assert e.text != last_unstable, "stale unstable re-emitted after commit"
            last_unstable = e.text


def assert_batch_degenerate(events):
    """I7: batch mode = exactly one committed segment, equal to the transcript."""
    committed = _committed(events)
    assert len(committed) == 1, f"batch emitted {len(committed)} committed segments"
    done = events[-1]
    assert isinstance(done, TranscriptionDone)
    assert done.text.strip() == committed[0].text.strip()


# ---------------------------------------------------------------------------
# Scripted decode + fake audio (no model)
# ---------------------------------------------------------------------------


def scripted_decode(word_per_second: str = "w"):
    """decode(samples, offset) -> Hypothesis with one word per second of audio,
    deterministically placed — successive growing windows agree on the shared
    prefix (LocalAgreement's ideal input). Word texts carry a **leading**
    space, matching faster-whisper's natural spacing (" word"), and are
    labeled by **absolute** audio position — a real decoder recognizes the
    same audio as the same words after the window frontier advances (labeling
    by window-relative index would relabel old audio as new words)."""

    def decode(samples: np.ndarray, offset: float) -> Hypothesis:
        n = int(len(samples) / 16_000)
        words = [
            Word(
                text=f" {word_per_second}{round(offset + i)}",
                start=offset + i,
                end=offset + i + 0.9,
            )
            for i in range(n)
        ]
        return Hypothesis(words=words)

    return decode


async def fake_audio(seconds: float, chunk_s: float = 0.5):
    n_chunks = int(seconds / chunk_s)
    for _ in range(n_chunks):
        yield PcmChunk(data=b"\x00\x00" * int(16_000 * chunk_s), format=FORMAT)


async def run_loop(seconds, cadence=1.0, cap=30.0):
    events = []

    async def emit(e):
        events.append(e)

    transcript = await run_streaming_loop(
        fake_audio(seconds),
        emit,
        scripted_decode(),
        LocalAgreement(),
        cadence_seconds=cadence,
        window_cap_seconds=cap,
    )
    events.append(TranscriptionDone(text=transcript))
    return events, transcript


# ---------------------------------------------------------------------------
# Loop-level invariant tests
# ---------------------------------------------------------------------------


@pytest.mark.asyncio
async def test_redecode_loop_commits_progressively_and_completes():
    """I1/I2/I3/I5 over a 10 s session: ≥1 commit before end, unstable seen,
    done == concatenation."""
    events, _transcript = await run_loop(seconds=10)
    committed = _committed(events)
    assert len(committed) >= 2, "expected progressive commits mid-session"
    assert _unstable(events), "expected unstable hypotheses during the session"
    assert_append_only_and_complete(events)
    assert_unstable_wellformed(events)
    assert_commit_clears_unstable(events)


@pytest.mark.asyncio
async def test_redecode_loop_bounded_window_completes():
    """I6: a 5 s cap over 12 s of audio keeps the window bounded; commits
    land and nothing is lost (the force path itself is unit-tested on the
    strategy)."""
    events, _transcript = await run_loop(seconds=12, cap=5.0)
    assert len(_committed(events)) >= 1
    assert_append_only_and_complete(events)


@pytest.mark.asyncio
async def test_committed_chunks_keep_natural_spacing():
    """I2 mechanics: committed chunks after the first keep their leading
    space (whisper natural spacing), so an injector concatenating them as
    they land reproduces single-spaced text — no missing or doubled spaces."""
    events, transcript = await run_loop(seconds=10)
    committed = _committed(events)
    assert len(committed) >= 2
    assert not committed[0].text.startswith(" "), "first chunk sheds its leading space"
    for e in committed[1:]:
        assert e.text.startswith(" "), f"later chunk lost its leading space: {e.text!r}"
    concat = "".join(e.text for e in committed)
    assert "  " not in concat, f"doubled spaces in concatenation: {concat!r}"
    assert transcript == concat


@pytest.mark.asyncio
async def test_unstable_never_restates_committed_text():
    """Display semantics: an unstable emission is the *uncommitted remainder*
    of the hypothesis — words a previous commit already emitted must not
    reappear (in-field preedit would otherwise duplicate committed text),
    and it keeps its natural leading space once text has been committed."""
    events, _ = await run_loop(seconds=10)
    seen_committed: list[str] = []
    for e in _finals(events):
        if e.disposition == Disposition.COMMITTED:
            seen_committed.append(e.text.strip())
        else:
            for done_text in seen_committed:
                assert done_text not in e.text, (
                    f"unstable restated committed text {done_text!r}: {e.text!r}"
                )
            if seen_committed and e.text:
                assert e.text.startswith(" "), (
                    f"unstable tail after commits must keep its leading space: {e.text!r}"
                )


@pytest.mark.asyncio
async def test_chunked_loop_commits_per_pause_and_completes():
    """Chunked mode (SilenceCut, 008 US3): no re-decode, no unstable — a cut
    past the arm commits the region wholesale; the I5 tail commits the rest;
    done == verbatim concatenation, no duplicates across the 1 s overlap."""
    rng = np.random.default_rng(7)

    def pcm(seconds: float, speech: bool) -> bytes:
        n = int(seconds * 16_000)
        if not speech:
            return b"\x00\x00" * n
        noise = rng.standard_normal(n)
        noise = noise * (0.05 / np.sqrt(np.mean(noise * noise)))
        return (noise * 32767).astype(np.int16).tobytes()

    # 16 s speech, 1 s pause (cuts past the 15 s arm), 4 s speech (I5 tail).
    plan = [(16.0, True), (1.0, False), (4.0, True)]

    async def audio():
        for seconds, speech in plan:
            for _ in range(int(seconds / 0.5)):
                yield PcmChunk(data=pcm(0.5, speech), format=FORMAT)

    events = []

    async def emit(e):
        events.append(e)

    transcript = await run_streaming_loop(
        audio(),
        emit,
        scripted_decode(),
        SilenceCut(),
        cadence_seconds=1.0,
        window_cap_seconds=65.0,
    )
    events.append(TranscriptionDone(text=transcript))
    committed = _committed(events)
    assert len(committed) == 2, (
        f"expected pause commit + tail commit, got {[e.text for e in committed]}"
    )
    assert not _unstable(events), "chunked mode emits no unstable by design"
    # The first commit covers the region up to the cut (~17 s of audio at one
    # word per second); the tail covers the rest — no word committed twice.
    all_words = "".join(e.text for e in committed).split()
    assert len(all_words) == len(set(all_words)), f"duplicated words: {all_words}"
    assert_append_only_and_complete(events)


@pytest.mark.asyncio
async def test_batch_degenerate_event_stream():
    """I7 harness sanity: a canonical batch event list passes."""
    events = [
        TranscriptionFinal(
            text="hello world", disposition=Disposition.COMMITTED, segment_index=None
        ),
        TranscriptionDone(text="hello world"),
    ]
    assert_batch_degenerate(events)


# ---------------------------------------------------------------------------
# Overlap-dedupe units (I2 mechanics) — the commit-boundary duplication bugs
# observed live 2026-07-27/28 ("or or", "I bus. bus")
# ---------------------------------------------------------------------------

from myna.testbed.streaming.loop import _alignment_drop, _drop_committed


def test_drop_committed_survives_silence_compression():
    # Live bug (2026-07-28): "...quite well." committed, then ~16 s of
    # silence, then "My name is Charlie" — the VAD-free re-decode compressed
    # the pause and re-timed the already-committed overlap words ~16 s late,
    # so a timestamp-gated dedupe kept them: "quite well. well. My name is
    # Charlie". Alignment must drop them regardless of timestamps.
    committed = ["pre-edit", "is", "actually", "working", "quite", "well"]
    through = 50.0
    words = [
        Word(text=" well.", start=66.0, end=66.5),  # re-timed old word
        Word(text=" My", start=66.6, end=66.9),
        Word(text=" name", start=66.9, end=67.2),
        Word(text=" is", start=67.2, end=67.4),
        Word(text=" Charlie.", start=67.4, end=68.0),
    ]
    kept = _drop_committed(words, committed, through)
    assert [w.text for w in kept] == [" My", " name", " is", " Charlie."]


def test_drop_committed_merged_boundary_token():
    # Live bug (2026-07-28, Spanish): " Mi nombre es Carlos." committed, a
    # pause, then the re-decode merged the overlap words into ONE token
    # (" escarlos.") — word-text alignment can't match a merged token, so it
    # was committed again. Character-level (squashed) alignment must drop it
    # even though its timestamp is late (silence compression).
    committed = ["mi", "nombre", "es", "carlos"]
    through = 20.0
    words = [Word(text=" escarlos.", start=21.0, end=21.6)]
    assert _drop_committed(words, committed, through) == []
    # And the squashed equivalent with a genuinely-new tail keeps the tail:
    words = [
        Word(text=" escarlos.", start=21.0, end=21.6),
        Word(text=" García", start=21.6, end=22.1),
    ]
    kept = _drop_committed(words, committed, through)
    assert [w.text for w in kept] == [" García"]


def test_drop_committed_resegmented_word_after_alignment():
    # Live bug (2026-09-10, myna-whisper base/int8_float32 streaming). Inputs
    # below are the measured dedupe trace, not a reconstruction:
    #   through=1.560 tail=['little','wrinkles','gathered']
    #   in=[' Many'(0.56,0.7), ' little'(0.7,0.94), ' wrinkles'(0.94,1.22), ...]
    #   drop=3 -> kept=[' gather', ' between', ...]
    # "gathered" was committed; the re-decode of the overlap emitted "gather"
    # (the trailing "ed" migrated), so the alignment matched the overlap
    # through the word *before* it and stopped one short. Emitted transcript:
    # "Many little wrinkles gathered gather between his eyes" - an insertion in
    # append-only committed text. The timestamp signal cannot see it either:
    # the re-timed word ends after the committed frontier.
    committed = ["many", "little", "wrinkles", "gathered"]
    through = 1.560
    words = [
        Word(text=" Many", start=0.56, end=0.70),
        Word(text=" little", start=0.70, end=0.94),
        Word(text=" wrinkles", start=0.94, end=1.22),
        Word(text=" gather", start=1.22, end=1.61),  # re-segmented "gathered"
        Word(text=" between", start=1.61, end=1.90),
        Word(text=" his", start=1.90, end=2.02),
    ]
    kept = _drop_committed(words, committed, through)
    assert [w.text for w in kept] == [" between", " his"]


def test_drop_committed_keeps_new_word_that_prefixes_committed_tail():
    # The guard: a genuinely new word that happens to be a prefix of the last
    # committed word must survive. With no overlap region matched there is no
    # alignment drop to extend, so the re-segmentation rule never fires.
    committed = ["i", "watched", "them", "gathered"]
    through = 2.40
    words = [
        Word(text=" gather", start=2.60, end=2.95),  # genuinely new speech
        Word(text=" here", start=2.95, end=3.20),
    ]
    kept = _drop_committed(words, committed, through)
    assert [w.text for w in kept] == [" gather", " here"]


def test_drop_committed_keeps_genuine_repetition():
    # "no. No way.": the overlap re-decode re-transcribes the OLD "no" too —
    # the leftmost match drops only that instance; the genuine one survives.
    committed = ["i", "said", "no"]
    through = 10.0
    words = [
        Word(text=" no", start=9.2, end=9.9),  # old instance (in overlap)
        Word(text=" No", start=10.5, end=10.9),  # genuinely new
        Word(text=" way.", start=10.9, end=11.4),
    ]
    kept = _drop_committed(words, committed, through)
    assert [w.text for w in kept] == [" No", " way."]


def test_alignment_drop_anchors_on_frontier_despite_overlap_churn():
    # The re-decode changed earlier overlap words ("in some way or" → "and
    # some white or"); the old exact prefix==suffix match returned 0 and the
    # boundary word leaked through ("or or"). The frontier-anchored suffix
    # match must find "or" and drop through it.
    tail = ["in", "some", "way", "or"]
    new = ["and", "some", "white", "or", "other"]
    assert _alignment_drop(tail, new) == 4  # and/some/white/or all drop


def test_alignment_drop_not_partitioned_by_later_matches():
    # Genuinely-new words AFTER the boundary ("that he has") match older
    # committed words; a greedy global matcher partitions the search space
    # and loses the frontier run. Direct suffix search must still find it.
    tail = ["he", "began", "to", "wish", "that", "he", "had", "in", "some", "way", "or"]
    new = ["and", "some", "white", "or", "other", "that", "he", "has", "sent"]
    assert _alignment_drop(tail, new) == 4


def test_alignment_drop_full_frontier_run():
    tail = ["he", "began", "to"]
    new = ["he", "began", "to", "wish", "that"]
    assert _alignment_drop(tail, new) == 3


def test_alignment_drop_leftmost_occurrence_for_repeats():
    # A genuinely repeated phrase keeps its second occurrence.
    tail = ["way", "or"]
    new = ["way", "or", "way", "or", "other"]
    assert _alignment_drop(tail, new) == 2


def test_alignment_drop_no_frontier_match():
    assert _alignment_drop(["a", "b"], ["x", "y", "z"]) == 0
    assert _alignment_drop([], ["x"]) == 0
    assert _alignment_drop(["a"], []) == 0


def test_alignment_drop_abstains_when_claimed_region_exceeds_overlap():
    # Watermark regression (2026-07-28, stream-2277-02 tail-mutation):
    # committed "...Then he rang the ball. No answer."; the tail decode of
    # genuinely-new audio said "he rang again this time harder still no
    # answer" and the clipped overlap never re-surfaced the OLD "no
    # answer". The only suffix occurrence sat at the END of the new stream
    # and the unbounded search dropped all 9 genuinely-new words. The old
    # region re-transcribes only the window's 1 s overlap — it can never be
    # 9 words — so the alignment must abstain entirely.
    tail = [
        "perhaps",
        "could",
        "do",
        "it",
        "up",
        "here",
        "then",
        "he",
        "rang",
        "the",
        "ball",
        "no",
        "answer",
    ]
    new = ["he", "rang", "again", "this", "time", "harder", "still", "no", "answer"]
    assert _alignment_drop(tail, new) == 0


def test_alignment_drop_abstains_instead_of_falling_through_to_short_suffix():
    # A 6-word claim already exceeds the overlap bound — and the 2-char
    # suffix "er" lives inside "harder", so falling through to shorter
    # suffixes would eat the same genuinely-new words more loosely.
    # Abstention must be total (no shorter-suffix retry, no partial drop).
    tail = ["this", "time", "harder"]
    new = ["he", "rang", "again", "this", "time", "harder", "still", "no", "answer"]
    assert _alignment_drop(tail, new) == 0
    # The same frontier run within the physical overlap bound still drops:
    new_short = ["this", "time", "harder", "still", "no", "answer"]
    assert _alignment_drop(tail, new_short) == 3


def test_alignment_drop_abstains_when_the_match_ends_inside_a_word():
    # Parakeet long-form, 2026-09-17: "and" was held back at a cut, so the
    # re-decode began with new words only. The frontier suffix "es" of
    # "proteges" matched inside "less" and dropped "and more or".
    tail = ["one", "of", "his", "proteges"]
    assert _alignment_drop(tail, ["and", "more", "or", "less", "of", "a", "favorite"]) == 0
    assert _alignment_drop(["wrinkles", "gather"], ["wrinkles", "gathered", "between"]) == 0


def test_alignment_drop_steps_over_punctuation_inside_the_overlap():
    # SenseVoice tokens are single characters and "。" squashes to nothing:
    # the drop must not stop at it and re-commit the "去" after it.
    tail = ["我", "们", "今", "天", "。", "去"]
    assert _alignment_drop(tail, ["今", "天", "。", "去", "公", "园"]) == 4
    assert _alignment_drop(["no", "answer"], ["no", "-", "answer", "yes"]) == 3


def test_punctuation_does_not_count_toward_the_overlap_bound():
    assert _alignment_drop(list("abcde"), ["a", "-", "b", "c", "d", "e", "x"]) == 6


def test_alignment_drop_keeps_punctuation_after_the_overlap():
    assert _alignment_drop(["我", "们", "去"], ["们", "去", "。", "公", "园"]) == 2


def test_alignment_drop_bounds_unspaced_script_by_characters():
    # One second of overlap holds several CJK characters, each its own token;
    # two of them weigh one word against the overlap bound.
    tail = list("我们明天早上去公园")
    assert _alignment_drop(tail, list("明天早上去公园散步")) == 7
    assert _alignment_drop(list("一二三四五六七八九十"), list("一二三四五六七八九十好")) == 10
    assert _alignment_drop(list("一二三四五六七八九十上"), list("一二三四五六七八九十上好")) == 0
    assert _alignment_drop(list("abcd我们"), list("abcd我们")) == 6
    assert _alignment_drop(list("abcde我"), list("abcde我x")) == 0


def test_drop_committed_keeps_new_tail_ending_in_frontier_repeat():
    # Full `_drop_committed` path for the watermark regression: nothing may
    # be dropped even though the new tail ends with the committed frontier
    # phrase.
    committed = ["then", "he", "rang", "the", "ball", "no", "answer"]
    through = 24.0
    words = [
        Word(text=" He", start=24.2, end=24.5),
        Word(text=" rang", start=24.5, end=24.8),
        Word(text=" again", start=24.8, end=25.2),
        Word(text=" this", start=25.2, end=25.5),
        Word(text=" time", start=25.5, end=25.8),
        Word(text=" harder.", start=25.8, end=26.3),
        Word(text=" Still", start=26.3, end=26.6),
        Word(text=" no", start=26.6, end=26.8),
        Word(text=" answer.", start=26.8, end=27.2),
    ]
    kept = _drop_committed(words, committed, through)
    assert [w.text for w in kept] == [w.text for w in words]


# ---------------------------------------------------------------------------
# RollingWindow units (I6 mechanics)
# ---------------------------------------------------------------------------


RATE = 16_000


def _indexed_pcm(first: int, n: int) -> bytes:
    """PCM whose sample value is its absolute index / 4 (int16 holds 5 s)."""
    return (np.arange(first, first + n) // 4).astype(np.int16).tobytes()


def _first_index(window: RollingWindow, **bounds) -> int:
    return round(float(window.samples(**bounds)[0]) * 32768) * 4


def test_window_fill_stops_at_the_cap():
    w = RollingWindow(window_cap_seconds=5.0, overlap_seconds=0.0)
    taken = w.fill(_indexed_pcm(0, 6 * RATE))
    assert taken == 5 * RATE * 2
    assert w.full
    assert w.retained == 5 * RATE
    assert w.fill(b"\x00\x00") == 0
    assert w.end == 5.0
    assert w.window_seconds == 5.0


def test_window_is_not_full_below_the_cap():
    w = RollingWindow(window_cap_seconds=5.0, overlap_seconds=0.0)
    w.fill(_indexed_pcm(0, 5 * RATE - 1))
    assert not w.full


def test_window_refuses_half_samples():
    w = RollingWindow(window_cap_seconds=5.0, overlap_seconds=0.0)
    with pytest.raises(ValueError, match=r"^PCM must hold whole 16-bit samples$"):
        w.fill(b"\x00\x00\x00")
    assert w.received == 0


def test_window_retire_keeps_the_overlap():
    w = RollingWindow(window_cap_seconds=5.0, overlap_seconds=1.0)
    w.fill(_indexed_pcm(0, 5 * RATE))
    w.retire(4 * RATE)
    assert w.processed_through == 4 * RATE
    assert w.retained_start == 3 * RATE
    assert w.start == 3.0
    assert w.window_seconds == 2.0
    assert len(w.samples()) == 2 * RATE
    assert _first_index(w) == 3 * RATE


def test_window_retire_is_monotonic_and_bounded_by_received():
    w = RollingWindow(window_cap_seconds=5.0, overlap_seconds=1.0)
    w.fill(_indexed_pcm(0, 5 * RATE))
    w.retire(4 * RATE)
    w.retire(2 * RATE)
    assert w.processed_through == 4 * RATE
    assert w.retained_start == 3 * RATE
    w.retire(9 * RATE)
    assert w.processed_through == 5 * RATE
    assert w.retained_start == 4 * RATE


def test_window_retire_within_the_overlap_drops_nothing():
    w = RollingWindow(window_cap_seconds=5.0, overlap_seconds=1.0)
    w.fill(_indexed_pcm(0, 2 * RATE))
    w.retire(RATE // 2)
    assert w.retained_start == 0
    assert w.retained == 2 * RATE


def test_window_samples_clamp_to_what_is_retained():
    w = RollingWindow(window_cap_seconds=5.0, overlap_seconds=1.0)
    w.fill(_indexed_pcm(0, 5 * RATE))
    w.retire(3 * RATE)
    assert _first_index(w, first=0) == 2 * RATE
    assert len(w.samples(first=0)) == 3 * RATE
    assert _first_index(w, first=4 * RATE) == 4 * RATE
    assert len(w.samples(end=4 * RATE)) == 2 * RATE
    assert len(w.samples(end=9 * RATE)) == 3 * RATE
    assert len(w.samples(first=4 * RATE, end=3 * RATE)) == 0


@pytest.mark.parametrize(
    ("cap", "overlap", "message"),
    [
        (4.9, 0.0, "^window_cap_seconds must be >= 5$"),
        (5.0, -0.1, r"^overlap_seconds must be in \[0, window_cap_seconds\)$"),
        (5.0, 5.0, r"^overlap_seconds must be in \[0, window_cap_seconds\)$"),
    ],
)
def test_window_rejects_unbounded_configurations(cap, overlap, message):
    with pytest.raises(ValueError, match=message):
        RollingWindow(window_cap_seconds=cap, overlap_seconds=overlap)


def test_window_samples_are_normalised_float32():
    w = RollingWindow(window_cap_seconds=5.0, overlap_seconds=0.0)
    w.fill(np.array([-32768, 16384], dtype=np.int16).tobytes())
    out = w.samples()
    assert out.dtype == np.float32
    assert out.tolist() == [-1.0, 0.5]


def test_window_accepts_the_smallest_configuration():
    w = RollingWindow(window_cap_seconds=5.0, overlap_seconds=0.0)
    assert w.cap == 5 * RATE
    assert w.overlap == 0


# ---------------------------------------------------------------------------
# Chunked partials (2026-08-28): unstable display text between commits
# ---------------------------------------------------------------------------


def _speech_pcm(rng):
    """(seconds, speech) -> PCM. Silence is digital zero so SilenceCut's VAD
    reads it as a pause; speech is noise at an RMS the VAD arms on."""

    def pcm(seconds: float, speech: bool) -> bytes:
        n = int(seconds * 16_000)
        if not speech:
            return b"\x00\x00" * n
        noise = rng.standard_normal(n)
        noise = noise * (0.05 / np.sqrt(np.mean(noise * noise)))
        return (noise * 32767).astype(np.int16).tobytes()

    return pcm


async def _chunked_session(
    partial_cadence, partial_tail=None, decode=None, decide_seams=False, display_decode=None
):
    """16 s speech, 1 s pause (cuts past the 15 s arm), 4 s speech (I5 tail)."""
    rng = np.random.default_rng(7)
    pcm = _speech_pcm(rng)
    plan = [(16.0, True), (1.0, False), (4.0, True)]

    async def audio():
        for seconds, speech in plan:
            for _ in range(int(seconds / 0.5)):
                yield PcmChunk(data=pcm(0.5, speech), format=FORMAT)

    events = []

    async def emit(e):
        events.append(e)

    transcript = await run_streaming_loop(
        audio(),
        emit,
        decode or scripted_decode(),
        SilenceCut(),
        cadence_seconds=1.0,
        window_cap_seconds=65.0,
        partial_cadence_seconds=partial_cadence,
        partial_tail_seconds=partial_tail,
        decide_seams=decide_seams,
        display_decode=display_decode,
    )
    events.append(TranscriptionDone(text=transcript))
    return events, transcript


@pytest.mark.asyncio
async def test_chunked_partials_show_text_long_before_the_first_commit():
    """The point of the whole thing: at a 15 s arm the first commit is ~17 s
    in, and without partials the screen is blank until then."""
    events, _ = await _chunked_session(partial_cadence=1.0)

    finals = _finals(events)
    first_unstable = next(i for i, e in enumerate(finals) if e.disposition == Disposition.UNSTABLE)
    first_committed = next(
        i for i, e in enumerate(finals) if e.disposition == Disposition.COMMITTED
    )
    assert first_unstable < first_committed, "partials must precede the first commit"
    assert_unstable_wellformed(events)
    assert_commit_clears_unstable(events)
    assert_append_only_and_complete(events)


@pytest.mark.asyncio
async def test_chunked_partials_leave_committed_text_untouched():
    """Unstable text is display-only: turning partials on must not move a
    single character of the transcript."""
    with_partials, transcript_on = await _chunked_session(partial_cadence=1.0)
    without, transcript_off = await _chunked_session(partial_cadence=None)

    assert transcript_on == transcript_off
    assert [e.text for e in _committed(with_partials)] == [e.text for e in _committed(without)]
    assert not _unstable(without), "partials off must stay silent between cuts"


def _last_display_before_first_commit(events):
    last = None
    for e in _finals(events):
        if e.disposition == Disposition.COMMITTED:
            break
        last = e.text
    return last


@pytest.mark.asyncio
async def test_chunked_partial_display_covers_the_whole_uncommitted_span():
    """By default a tick decodes the whole uncommitted window, so the display
    grows with the speaker instead of sliding: a preedit region that drops its
    first words reads as the app deleting them."""
    events, _ = await _chunked_session(partial_cadence=1.0)

    assert _unstable(events), "expected unstable ticks"
    # scripted_decode labels each word by its absolute second, so a display
    # that starts at w0 and reaches w15 covers the full 16 s before the cut.
    shown = _last_display_before_first_commit(events)
    assert shown is not None
    words = shown.split()
    assert words[0] == "w0", f"display lost its head: {shown!r}"
    assert words == [f"w{i}" for i in range(len(words))], f"display is not contiguous: {words}"
    assert len(words) > 10, f"display covers only part of the uncommitted span: {words}"


@pytest.mark.asyncio
async def test_partial_tail_cap_trades_the_head_away_and_says_so():
    """The cap exists to buy compute back on a weak machine. It is a real
    trade: the display then shows only the last N seconds. Pinned so nobody
    reintroduces the stitching that made this look free (see
    `_chunked_partial`) without re-reading why it was removed."""
    events, _ = await _chunked_session(partial_cadence=1.0, partial_tail=6.0)

    shown = _last_display_before_first_commit(events)
    words = shown.split()
    assert words[0] != "w0", "a capped tick cannot still be showing the utterance head"
    assert len(words) <= 7, f"a 6 s cap must show ~6 s of words, got {words}"


@pytest.mark.asyncio
async def test_chunked_partial_that_decodes_to_nothing_keeps_the_last_text():
    """An empty decode is more often the model faltering on this window than
    silence — blanking the preedit on it would make the text flicker."""
    calls = {"n": 0}
    base = scripted_decode()

    def flaky(samples, offset):
        calls["n"] += 1
        # Collapse every other tick, the way the encoder does on some windows.
        return Hypothesis(words=[]) if calls["n"] % 2 == 0 else base(samples, offset)

    events, _ = await _chunked_session(partial_cadence=1.0, decode=flaky)

    unstable = _unstable(events)
    assert unstable, "a collapsing tick must not silence the whole stream"
    assert all(e.text.strip() for e in unstable), "never emit an empty unstable"
    # And within a commit epoch the text never goes backwards over one.
    epoch: list[int] = []
    for e in _finals(events):
        if e.disposition == Disposition.COMMITTED:
            epoch = []
            continue
        epoch.append(len(e.text.split()))
        assert epoch == sorted(epoch), f"display shrank on a collapsed tick: {epoch}"


# ---------------------------------------------------------------------------
# The partial budget (PARTIAL_BUDGET): a tick costs what the window costs, so
# a fixed cadence has no bound on decode work per second of audio.
# ---------------------------------------------------------------------------

_COST_PER_WINDOW_SECOND = 0.04  # 2.4 s at the 60 s force cut, as parakeet int8 measures


async def _growing_window_session(monkeypatch, *, partial_budget, seconds=90.0):
    """Speech with no pause, so nothing but the force cut bounds the window.

    Decode cost is charged to a fake ``perf_counter`` proportional to the
    window handed over, which is what makes the budget observable without
    sleeping: the loop's own telemetry then reports the decode seconds each
    kind spent per second of audio.
    """
    clock = {"t": 0.0}
    monkeypatch.setattr(loop_module.time, "perf_counter", lambda: clock["t"])
    inner = scripted_decode()

    def decode(samples, offset):
        clock["t"] += len(samples) / 16_000 * _COST_PER_WINDOW_SECOND
        return inner(samples, offset)

    rng = np.random.default_rng(7)
    pcm = _speech_pcm(rng)

    async def audio():
        for _ in range(int(seconds / 0.5)):
            yield PcmChunk(data=pcm(0.5, True), format=FORMAT)

    events = []

    async def emit(e):
        events.append(e)

    telemetry = StreamingTelemetry()
    transcript = await run_streaming_loop(
        audio(),
        emit,
        decode,
        SilenceCut(),
        cadence_seconds=1.0,
        window_cap_seconds=65.0,
        partial_cadence_seconds=0.5,
        telemetry=telemetry,
        partial_budget=partial_budget,
    )
    events.append(TranscriptionDone(text=transcript))
    return events, transcript, telemetry


def _partial_seconds_per_audio_second(telemetry):
    partial = sum(s.wall_seconds for s in telemetry.samples if s.kind == "partial")
    return partial / telemetry.audio_seconds_ingested


@pytest.mark.asyncio
async def test_a_fixed_partial_cadence_cannot_keep_up_with_its_own_audio(monkeypatch):
    """The defect, with the budget switched off: the window grows to the force
    cut, every tick re-decodes all of it, and the loop asks for more decode
    seconds than the speaker gives it seconds of speech. Nothing downstream
    can absorb that - the ingress queue fills and committed text lands late."""
    _, _, telemetry = await _growing_window_session(monkeypatch, partial_budget=0)

    assert _partial_seconds_per_audio_second(telemetry) > 1.0


@pytest.mark.asyncio
@pytest.mark.parametrize("budget", [None, 0.25])
async def test_the_partial_budget_bounds_decode_per_second_of_audio(monkeypatch, budget):
    """However long the utterance runs and however slow the machine is. The
    overshoot is one tick's growth: the spacing is set from the last tick's
    cost, and the window it decodes is a little longer every time."""
    _, _, telemetry = await _growing_window_session(monkeypatch, partial_budget=budget)

    asked = PARTIAL_BUDGET if budget is None else budget
    spent = _partial_seconds_per_audio_second(telemetry)
    assert spent <= asked * 1.2, f"{spent:.2f} s of decode per second of audio"


def test_the_shipped_budget_leaves_the_rest_of_the_second_to_commit():
    assert 0 < PARTIAL_BUDGET <= 0.6


@pytest.mark.asyncio
async def test_the_partial_budget_leaves_committed_text_untouched(monkeypatch):
    """Backing the display off is display-only: the cut decodes that commit
    text are neither skipped nor delayed by it."""
    bounded, transcript_on, _ = await _growing_window_session(monkeypatch, partial_budget=None)
    unbounded, transcript_off, _ = await _growing_window_session(monkeypatch, partial_budget=0)

    assert transcript_on == transcript_off
    assert [e.text for e in _committed(bounded)] == [e.text for e in _committed(unbounded)]
    assert_append_only_and_complete(bounded)


@pytest.mark.asyncio
async def test_a_cut_restores_the_configured_cadence(monkeypatch):
    """The window the cut retired is what made the ticks expensive, so the
    estimate the backoff runs on goes with it - otherwise the display would
    stay slow for seconds after the speaker's pause made it cheap again."""
    _, _, telemetry = await _growing_window_session(monkeypatch, partial_budget=None)

    kinds = [s.kind for s in telemetry.samples]
    assert "commit" in kinds, "expected the force cut"
    after = telemetry.samples[kinds.index("commit") + 1 :]
    first = next(s for s in after if s.kind == "partial")
    assert first.window_seconds <= 1.5, (
        f"the first tick after a cut waited for {first.window_seconds:.1f} s of audio"
    )


def _region_decode(*regions: str):
    """The decode of the region before the pause (it starts at 0) answers the
    first text and any later decode the second, word by word over the audio
    it was given, as a decoder run on that region alone."""

    def decode(samples, offset):
        if len(samples) < 16_000 * 3:
            return Hypothesis(words=[])
        words = regions[0 if offset == 0 else 1].split()
        step = len(samples) / 16_000 / len(words)
        return Hypothesis(
            words=[
                Word(" " + w, offset + i * step, offset + (i + 1) * step)
                for i, w in enumerate(words)
            ]
        )

    return decode


def _sentence_decode(head: str, tail: str):
    """A decoder that knows what was said, as Parakeet does inside its window,
    but guesses at the window's edges as Parakeet does on a region decoded
    alone: it capitalises the first word it hears and ends the last one with
    a full stop. `_chunked_session` speaks ``head`` as its last words before
    the pause, ``tail`` after it."""
    lead = [f"w{i}" for i in range(16 - len(head.split()))]
    said = [*lead, *head.split()]
    truth = [Word(" " + w, i, i + 0.9) for i, w in enumerate(said)]
    truth += [Word(" " + w, 17 + i, 17.9 + i) for i, w in enumerate(tail.split())]

    def decode(samples, offset):
        end = offset + len(samples) / 16_000
        heard = [w for w in truth if w.start >= offset - 1e-3 and w.end <= end + 1e-3]
        if not heard:
            return Hypothesis(words=[])
        first, last = heard[0], heard[-1]
        bare = first.text.strip()
        heard[0] = Word(" " + bare[0].upper() + bare[1:], first.start, first.end)
        if len(heard) > 1 and not last.text.rstrip().endswith((".", "?", "!", ",")):
            heard[-1] = Word(last.text + ".", last.start, last.end)
        return Hypothesis(words=heard)

    return decode


@pytest.mark.asyncio
@pytest.mark.parametrize(
    ("head", "tail", "joined"),
    [
        # A pause inside a sentence: the region alone guessed a full stop.
        ("their due", "the machine's prowess was", "their due the machine's prowess was."),
        (
            "personalized class",
            "pitched to each learner",
            "personalized class pitched to each learner.",
        ),
        # A pause that ends a sentence keeps its full stop and capital.
        ("their due.", "The machine's prowess was", "their due. The machine's prowess was."),
        ("each other?", "To empathize with", "each other? To empathize with."),
        # d57f29b1's cases: a clause carries on after a comma or semicolon.
        ("my fingers,", "as you can see", "my fingers, as you can see."),
        ("my fingers;", "but I agree", "my fingers; but I agree."),
        ("my fingers,", "I can see", "my fingers, I can see."),
        ("my fingers,", "Paris is nice", "my fingers, Paris is nice."),
    ],
)
@pytest.mark.parametrize("partials", [None, 1.0])
async def test_the_seam_of_a_pause_cut_is_punctuated_by_a_decode_that_hears_both_sides(
    head, tail, joined, partials
):
    events, transcript = await _chunked_session(
        partials, decode=_sentence_decode(head, tail), decide_seams=True
    )
    assert transcript.endswith(joined), transcript
    assert_append_only_and_complete(events)
    assert_unstable_wellformed(events)


@pytest.mark.asyncio
async def test_the_seam_decode_is_a_display_decode_and_the_commits_are_not():
    """The seam only reads a mark and a capital, so it must not run what a
    commit runs (the retry ladder, the language check): at the end of a long
    utterance that was 0.3 s of the wait for the final text."""
    decode = _sentence_decode("my fingers,", "as you can see")
    committed, shown = [], []

    def commit_decode(samples, offset):
        committed.append(len(samples))
        return decode(samples, offset)

    def display_decode(samples, offset):
        shown.append(len(samples))
        return decode(samples, offset)

    _, transcript = await _chunked_session(
        None, decode=commit_decode, decide_seams=True, display_decode=display_decode
    )

    assert transcript.endswith("my fingers, as you can see."), transcript
    assert len(shown) == 1
    assert len(committed) == 2


@pytest.mark.asyncio
async def test_a_region_alone_keeps_its_own_mark_when_the_next_decode_misses_its_last_word():
    """Without that word in the next decode, the region's own guess stands."""
    _, transcript = await _chunked_session(
        None,
        decode=_region_decode("w0 w1 w2 w3 my fingers.", "As you can see"),
        decide_seams=True,
    )
    assert transcript.strip().endswith("my fingers. As you can see")


@pytest.mark.asyncio
async def test_the_first_text_of_a_dictation_never_opens_on_a_comma():
    events, transcript = await _chunked_session(
        None, decode=_region_decode(",And in a fashion", "x")
    )
    assert transcript.startswith("And in a fashion")
    assert all(not e.text.startswith(",") for e in _finals(events))


@pytest.mark.asyncio
async def test_the_seam_is_decoded_while_the_speaker_talks_not_after_the_last_commit():
    """A draft already shows the words after the cut, so the seam decode runs
    then; the final commit does not wait for another one."""
    decode = _sentence_decode("my fingers,", "as you can see")
    order = []

    def commit_decode(samples, offset):
        order.append("commit")
        return decode(samples, offset)

    def display_decode(samples, offset):
        order.append("display")
        return decode(samples, offset)

    _, transcript = await _chunked_session(
        1.0, decode=commit_decode, decide_seams=True, display_decode=display_decode
    )

    assert transcript.endswith("my fingers, as you can see."), transcript
    assert order[-1] == "commit", order
