"""The streaming emission loop (feature 008).

Drives a RollingWindow + commit strategy over a live PCM chunk stream.
Re-decode strategies (local-agreement): the uncommitted window is re-decoded
on a cadence and the strategy decides what to commit when. Chunked policies
(SilenceCut, murmure-style — Parakeet TDT): the loop watches the audio for a
silence/force cut; only then is the region up to the cut decoded *once* and
committed wholesale — no re-decode, so committed text costs one decode per
chunk. Between cuts, ``partial_cadence_seconds`` re-decodes the tail of the
uncommitted window for *display* (see [`_chunked_partial`]): committed text is
untouched by it, and without it a chunked strategy shows nothing until its
first cut, which at the shipped 15 s arm is most of a minute in the worst
case. A tick costs what the growing window costs, so its spacing is bounded
by [`PARTIAL_BUDGET`] as well as by the cadence. Emits 007-contract events
(committed finals with monotonic ``segment_index``; unstable finals that
supersede the previous unstable) and returns the accumulated committed transcript — the caller
emits ``TranscriptionDone``.

Invariants enforced here (contracts/emission-semantics.md):
- I1/I2: committed text is append-only; the returned transcript is exactly
  the **verbatim** concatenation of committed emissions — chunks keep their
  natural inter-word whitespace (whisper word/segment texts carry leading
  spaces); only the utterance's first chunk sheds its leading space. A
  consumer reconstructs the transcript by concatenating, never by joining.
- I3: unstable emissions never carry a segment_index and never touch
  committed text. Unstable display text is the *uncommitted remainder* of the
  current hypothesis (overlap-deduped like commits) — it never restates text
  a previous commit already emitted.
- I4/I5: end-of-audio resolves the outstanding unstable tail — the remainder
  is committed (or dropped if empty) before return.
- I6: RollingWindow never holds more than its cap, and no decode input exceeds
  it. When a full window meets more audio the loop processes the whole window
  and retires it keeping only the overlap, whether or not it produced text.

The ``decode`` callable is injectable so the loop is testable without a model
and reusable across adapters (whisper re-decode, parakeet chunk-commit).
Signature: ``decode(samples: np.ndarray, offset_seconds: float) -> Hypothesis``
with word/segment times in *absolute* session seconds (offset added). It runs
in a worker thread.

``telemetry`` (perf T03, ``myna.testbed.harness.StreamingTelemetry``) is an
optional accumulator that records every decode call's kind/window/wall time
without touching commit or alignment logic - ``None`` on every production
call path, so it costs nothing there.
"""

from __future__ import annotations

import asyncio
import functools
import re
import time
from collections.abc import AsyncIterator, Awaitable, Callable
from concurrent.futures import ThreadPoolExecutor
from contextlib import AbstractContextManager, nullcontext

import numpy as np
from numpy.typing import NDArray

from myna.core import (
    Disposition,
    EventSink,
    PcmChunk,
    Segment,
    TranscriptionFinal,
    TranscriptionProgress,
)
from myna.core.zones import zone
from myna.testbed.harness import StreamingTelemetry

from .drafts import Drafts
from .strategies import (
    TAIL_GUARD_S,
    UNSPACED_CHARS,
    Hypothesis,
    LocalAgreement,
    SilenceCut,
    Word,
    boundary_commit,
)
from .window import RATE, RollingWindow, to_samples

# Tracy frame marks (dev tooling only, see myna.testbed.parakeet._TRACY):
# one frame per decode call, named by kind, so Tracy's frame-time view shows
# the streaming duty cycle directly - gaps between frames are idle time,
# frame width is decode wall time.
try:
    from tracy_client import ScopedFrame as _TracyFrame

    _TRACY = True
except ImportError:
    _TRACY = False


def _frame(name: str) -> AbstractContextManager[None]:
    return _TracyFrame(name) if _TRACY else nullcontext()


MIN_DECODE_S = 0.3  # don't bother decoding sub-300ms tails
_OVERLAP_LOOKBACK = 12  # words of committed history text-alignment dedupe uses
# Audio a cut keeps for the next region to hear what came before it, so the
# punctuation at the seam is decided by a decode that hears both sides.
SEAM_CONTEXT_S = 3.0
SEAM_WORDS = 3  # words of the next region the seam decode hears
_MARKS = ".?!,;:"

# The share of audio time partial ticks may spend decoding.
#
# A tick costs what the uncommitted window costs, and that window grows until
# something cuts it - on the parakeet int8 CPU engine one tick measures 211 ms
# at 10 s, 1088 ms at 40 s and 2416 ms at 60 s (the force cut). A *fixed*
# cadence therefore has no bound at all in the only unit that matters: at 0.5 s
# it asks for 4.8 s of decode per second of audio once the window is full, and
# the session stops keeping up with real time. What falls behind is not only
# the display - the loop is sequential, so the backlog delays the cut decodes
# that produce *committed* text too, and the ingress queue absorbs the rest.
#
# So the spacing between ticks is the last tick's own wall time divided by this
# fraction, whenever that exceeds the configured cadence: partial work per
# second of audio is then bounded by the fraction on any machine and at any
# window length, and the display refreshes more slowly exactly when a refresh
# got expensive. It is the display's own budget - the cut decodes that commit
# text are never skipped or delayed by it. The rest of the second is left for
# them, for the resampler and for everything else sharing the CPU.
PARTIAL_BUDGET = 0.5

# How far behind real time a re-decoding session may run before it stops
# drafting and commits what it has. A tick re-decodes the whole uncommitted
# window, so on a CPU too slow for it the decode takes longer than the audio
# it covers, the next window is longer still, and the lag grows without bound
# (large-v3-turbo on 4 CPU threads: 201 s of speech committed 777 s in, the
# last of it 9 minutes late). Past this lag the loop commits the last
# hypothesis, without another decode, and retires the window to it: the next
# decode is short and the session catches up. The words committed this way
# were not confirmed by a second pass, which is the price of staying live.
BEHIND_S = 4.0
# A wait for audio longer than this means nothing was queued: no lag.
IDLE_S = 0.02


# Minimum character overlap for the alignment to act: 1-char matches are too
# weak to drop on (single letters are everywhere); shorter matches fall back
# to the timestamp signal.
_MIN_OVERLAP_CHARS = 2

# Old content in a re-decode is physically bounded: it re-transcribes only
# the RollingWindow's 1 s of pre-frontier overlap audio, so the duplicate
# region is always a short *prefix* of the new hypothesis. At conversational
# speech rates the overlap holds ~2-3 words; 5 is a generous bound (300 wpm
# for a full second). A claimed duplicate region LONGER than that is new
# text coincidentally repeating committed text, and the alignment must
# abstain — matching there eats genuinely-new words (observed 2026-07-28,
# stream-2277-02/tail-mutation: committed "...the ball. No answer." +
# decode "he rang again this time harder still no answer" — the clipped
# overlap never re-surfaced the OLD "no answer", so the only match was the
# genuinely-new final one and the whole 9-word tail dropped). If
# `overlap_seconds` ever grows past ~2 s this bound should grow with it.
# A single character of an unspaced script is about a syllable, so two of
# them weigh one word against the bound.
_MAX_OVERLAP_WORDS = 5
_UNSPACED_CHAR = re.compile(f"[{UNSPACED_CHARS}]")


def _overlap_weight(part: str) -> float:
    if not part:
        return 0.0
    return 0.5 if len(part) == 1 and _UNSPACED_CHAR.match(part) else 1.0


def _squash(text: str) -> str:
    """Lowercased alphanumerics only — word boundaries and punctuation vanish,
    so merged/split re-decode tokens still align with the words they came
    from ("es"+"Carlos." ≈ "escarlos")."""
    return "".join(c for c in text.lower() if c.isalnum())


def _alignment_drop(tail: list[str], new: list[str]) -> int:
    """How many leading words of `new` correspond to already-committed text.

    Anchored on the *committed frontier*, at **character** level: word texts
    are squashed ([`_squash`]) and the longest suffix of the committed tail
    occurring in the new stream (leftmost occurrence) marks the duplicate
    region — everything up to its end is old. Character matching survives
    the two ways word-level matching fails:
    - decode churn inside the overlap window ("in some way or" → "and some
      white or" — the exact prefix==suffix match returned 0: "or or");
    - word-boundary churn after a pause — the re-decode merges committed
      words into one token ("es"+"Carlos." → " escarlos.") or splits them
      (observed live 2026-07-28: "escarlos." re-committed).
    A match must end where a word of the new stream ends; one ending
    mid-word is a coincidence inside genuinely new text and the alignment
    abstains. A word with no alphanumerics (punctuation such as "。") drops
    only inside the region. Greedy global
    matchers (difflib) are avoided deliberately: they can partition away the
    frontier run when genuinely-new words after it match older committed
    words.

    The claimed duplicate region is bounded at [`_MAX_OVERLAP_WORDS`]
    words, two unspaced-script characters to a word: old content
    re-transcribes only the window's 1 s overlap audio, so it is always a
    short prefix of the hypothesis. A match implying a
    longer drop is new text coincidentally repeating committed text — the
    alignment ABSTAINS (returns 0) rather than dropping new words, and does
    not fall through to shorter suffixes: those would match the same
    out-of-region text more loosely (a 2-char suffix like "er" lives inside
    "harder"), compounding the loss. Under-dropping leaks a visible
    duplicate; over-dropping silently loses words — on ambiguity, keep the
    words.
    """
    if not tail or not new:
        return 0
    tail_squash = _squash("".join(tail))
    parts = [_squash(w) for w in new]
    new_squash = "".join(parts)
    if not tail_squash or not new_squash:
        return 0
    end = 0
    max_k = min(len(tail_squash), len(new_squash))
    for k in range(max_k, _MIN_OVERLAP_CHARS - 1, -1):
        j = new_squash.find(tail_squash[-k:])
        if j < 0:
            continue  # this length absent; try a shorter suffix
        end = j + k
        break
    if not end:
        return 0
    drop = 0
    covered = 0
    weight = 0.0
    for part in parts:
        if covered == end or covered + len(part) > end:
            break
        covered += len(part)
        weight += _overlap_weight(part)
        drop += 1
    if covered != end:
        # The match ends inside a word: re-transcribed words end where words
        # end, so this is a coincidence within new text ("es" in "less").
        return 0
    if weight > _MAX_OVERLAP_WORDS:
        # The match claims more words than the overlap audio can hold — it
        # is new text repeating committed text (see _MAX_OVERLAP_WORDS).
        # Abstain entirely: no shorter-suffix retry (same spurious region,
        # looser match), no partial drop (the match is either wholly the
        # overlap re-transcription or wholly coincidence).
        return 0
    return drop


def _drop_resegmented(
    kept: list[Word], words: list[Word], committed_word_texts: list[str]
) -> list[Word]:
    """Drop the leading surviving word when it is the last committed word
    re-segmented into a truncation of itself.

    The third dedupe signal, for what the other two structurally cannot see
    (measured live 2026-09-11, real dedupe trace):

        through=1.560  tail=['little','wrinkles','gathered']
        in=[' Many'(0.56,0.70), ' little'(0.70,0.94), ' wrinkles'(0.94,1.22),
            ' gather'(1.22,1.61), ' between', ...]
        -> kept=[' gather', ' between', ...]      # "gathered gather"

    "gathered" was committed; the re-decode of the overlap emitted "gather" —
    the trailing "ed" migrated to the next token. Neither existing signal sees
    it: the word ends *after* the committed frontier (so the timestamp rule
    keeps it) and [`_alignment_drop`] is anchored on the committed tail's
    suffix, which a truncation of its last word cannot contain.

    Applied to the *surviving* head rather than the raw input head: which
    signal removed the words in front of it varies (here it was timestamps,
    with the alignment abstaining), so the rule keys off the boundary itself.

    Gated on something having been dropped in front of it — i.e. this really is
    the far edge of an overlap region. That gate is what protects genuinely new
    speech which happens to repeat a prefix of the committed tail: with no
    overlap, nothing precedes it and the rule never fires.

    Only the prefix direction is handled. The reverse — committed "gather",
    re-decoded as "gathered" — would have to drop the whole word to remove the
    duplicate, losing the new suffix with it; per this module's policy
    (under-drop leaks a visible duplicate, over-drop silently loses words), on
    that ambiguity keep the words.
    """
    if not kept or len(kept) == len(words) or not committed_word_texts:
        return kept
    head = _squash(_norm(kept[0].text))
    last = _squash(committed_word_texts[-1])
    if len(head) < _MIN_OVERLAP_CHARS or head == last or not last.startswith(head):
        return kept
    return kept[1:]


def _drop_committed(
    words: list[Word],
    committed_word_texts: list[str],
    committed_through: float,
) -> list[Word]:
    """Overlap dedupe (I2): drop words a previous commit already emitted.

    Three signals, unioned (a word is dropped if ANY marks it old):
    (a) timestamp — the word ends at/before the committed coverage;
    (b) character-level text alignment — the word sits inside the duplicate
    region reaching the committed frontier ([`_alignment_drop`]);
    (c) the leading *surviving* word is the last committed word re-segmented
    re-segmented the last committed word ([`_drop_resegmented`]), which (a) and
    (b) structurally cannot see. The
    alignment drop is **not** gated on timestamps: after a long silence the
    (VAD-free) re-decode compresses the pause and re-times already-committed
    overlap words arbitrarily late — observed live 2026-07-28 ("quite well."
    + [16 s silence] + "My name is Charlie" injected as "quite well. well.
    My name is Charlie") — so alignment is the only trustworthy dedupe
    signal there. The accepted trade-off: a genuinely *new* word that exactly
    repeats the frontier suffix is dropped when the overlap decode failed to
    re-transcribe the old instance (rare; a visible duplicate on every pause
    is worse, and the leftmost-longest rule keeps later repeats: "no. No
    way." survives).
    """
    tail = committed_word_texts[-_OVERLAP_LOOKBACK:]
    new = [_norm(w.text) for w in words]
    drop = _alignment_drop(tail, new)
    kept = [w for i, w in enumerate(words) if not (w.end <= committed_through + 1e-3 or i < drop)]
    return _drop_resegmented(kept, words, committed_word_texts)


def _norm(text: str) -> str:
    return text.strip().lower().strip(".,!?;:\"'“”")


def _join_natural(words: list[Word]) -> str:
    """Verbatim word-text join (natural spacing): whisper word texts carry
    their own leading whitespace, so joining verbatim keeps inter-word
    spaces. Only trailing whitespace is trimmed."""
    return "".join(w.text for w in words).rstrip()


# Words that open a sentence and are common nouns of nothing: after a comma
# they are mid-sentence, so a region decoded on its own must not capitalise
# them. Names are left alone, as is any language but English.
_SENTENCE_OPENERS = frozenset(
    [
        "a",
        "an",
        "and",
        "as",
        "at",
        "because",
        "but",
        "by",
        "for",
        "from",
        "he",
        "her",
        "his",
        "how",
        "i",
        "if",
        "in",
        "is",
        "it",
        "its",
        "my",
        "no",
        "not",
        "of",
        "on",
        "or",
        "our",
        "she",
        "so",
        "than",
        "that",
        "the",
        "their",
        "then",
        "there",
        "these",
        "they",
        "this",
        "those",
        "to",
        "we",
        "what",
        "when",
        "where",
        "which",
        "while",
        "who",
        "why",
        "with",
        "you",
        "your",
    ]
)


def _lower_opener(word: Word) -> Word:
    """``word`` without its capital when it is a common English sentence
    opener; "I", names and other languages are left alone."""
    bare = word.text.strip()
    letters = bare.rstrip(_MARKS)
    if letters.lower() not in _SENTENCE_OPENERS or letters == letters.lower() or letters == "I":
        return word
    return Word(word.text.replace(bare, bare[0].lower() + bare[1:], 1), word.start, word.end)


def _capitalise(word: Word) -> Word:
    bare = word.text.strip()
    if not bare or not bare[0].islower():
        return word
    return Word(word.text.replace(bare, bare[0].upper() + bare[1:], 1), word.start, word.end)


def _continue_sentence(words: list[Word], committed: list[str]) -> list[Word]:
    """A region decoded by itself starts a sentence; after committed text that
    ends on a comma, semicolon or colon it does not, so its first word loses
    the capital ("my fingers, As you can see"). "I" and its contractions stay."""
    if not words or not "".join(committed).rstrip().endswith((",", ";", ":")):
        return words
    return [_lower_opener(words[0]), *words[1:]]


def _split_mark(text: str) -> tuple[str, str]:
    """``text`` without its trailing punctuation marks, and the marks."""
    body = text.rstrip()
    bare = body.rstrip(_MARKS)
    return bare, body[len(bare) :]


def _withhold(words: list[Word]) -> tuple[list[Word], tuple[str, str]]:
    """The words without the last one's punctuation, and the seam: that
    word, normalised, and the mark this region alone gave it."""
    last = words[-1]
    bare, mark = _split_mark(last.text)
    return [*words[:-1], Word(bare, last.start, last.end)], (_norm(last.text), mark)


def _join_seam(
    seam: tuple[str, str], fresh: list[Word], heard: list[Word], cut: float
) -> tuple[str, list[Word]]:
    """The mark that closes the previous region and the casing of this
    region's first word, decided by ``heard``: a decode of the audio either
    side of the ``cut`` (in seconds). Its punctuation of the previous region's
    last word wins over the guess that region made alone, which ends every
    pause on a full stop. Where ``heard`` lacks that word, the region's own
    mark stands and the first word follows it."""
    word, mark = seam
    before = [i for i, w in enumerate(heard) if w.start < cut and _norm(w.text) == word]
    if before:
        mark = _split_mark(heard[before[-1]].text)[1]
        after = [w for w in heard[before[-1] + 1 :] if _norm(w.text) == _norm(fresh[0].text)]
        if after:
            first, said = fresh[0], after[0].text.strip()
            bare = first.text.strip()
            if bare[:1].lower() == said[:1].lower():
                text = first.text.replace(bare, said[:1] + bare[1:], 1)
                cased = Word(text, first.start, first.end)
                return mark, [cased, *fresh[1:]]
    ends = bool(mark) and mark[-1] in ".?!"
    first = _capitalise(fresh[0]) if ends else _lower_opener(fresh[0])
    return mark, [first, *fresh[1:]]


def words_to_segments(words: list[Word], text: str, granularity: str | None) -> tuple[Segment, ...]:
    """Convert committed ``Word`` spans to wire ``Segment`` tuples according to
    ``granularity`` (``"word"`` | ``"segment"`` | ``None``). Returns ``()`` when
    timestamps were not requested so dictation frames stay byte-identical."""
    if granularity is None or not words:
        return ()
    if granularity == "word":
        return tuple(
            Segment(start=w.start, end=max(w.end, w.start), text=w.text.strip())
            for w in words
            if w.text.strip()
        )
    stripped = text.strip()
    if not stripped:
        return ()
    start = words[0].start
    end = max(words[-1].end, start)
    return (Segment(start=start, end=end, text=stripped),)


def _utterance_edge(text: str, first: bool) -> str:
    """Strip the leading space of an utterance's *first* emission only —
    later chunks keep theirs so verbatim concatenation reconstructs the
    transcript (I2). Applies to committed and unstable emissions alike, so
    in-field preedit renders correctly after committed text. Nothing precedes
    the first emission, so a leading comma, semicolon or colon (a region cut
    in the middle of a clause) is dropped with it."""
    return text.lstrip(" \t\n,;:") if first else text


async def _chunked_partial(
    window: RollingWindow,
    run_decode: Callable[[NDArray[np.float32], float], Awaitable[Hypothesis]],
    fresh_words: Callable[[list[Word]], list[Word]],
    tail_seconds: float | None,
) -> list[Word] | None:
    """One unstable tick for a chunked strategy — display text only.

    Decodes the whole uncommitted window, so what is shown is always a single
    self-consistent hypothesis that grows as the speaker talks. ``None`` says
    "nothing to show this tick": leave whatever is on screen alone rather than
    blanking it, because an empty decode is more often the encoder faltering
    on this particular window than the speaker having said nothing.

    ``tail_seconds`` caps the decode at the last N seconds for machines that
    need the compute back. It is off by default, and it is a real trade, not a
    free optimisation: the display then shows only those N seconds and drops
    its head as the window slides. Stitching a longer display out of
    successive tails was tried and abandoned (2026-08-28) — each tick can only
    contribute its own first second to the stitched head, and a decode's first
    second is its least reliable part, so the head accumulated into nonsense
    ("Many little wrinkles his brow He could Arranged that Satisfactorily")
    while the full-window decode of the same audio read cleanly.
    """
    if tail_seconds and window.window_seconds > tail_seconds:
        first = window.received - to_samples(tail_seconds)
        offset, samples = first / RATE, window.samples(first=first)
    else:
        offset, samples = window.start, window.samples()
    hyp = await run_decode(samples, offset)
    return fresh_words(hyp.words) or None


async def run_streaming_loop(
    audio: AsyncIterator[PcmChunk],
    emit: EventSink,
    decode: Callable[[NDArray[np.float32], float], Hypothesis],
    strategy: LocalAgreement | SilenceCut,
    cadence_seconds: float = 1.0,
    window_cap_seconds: float = 30.0,
    overlap_seconds: float = 1.0,
    partial_cadence_seconds: float | None = None,
    partial_tail_seconds: float | None = None,
    telemetry: StreamingTelemetry | None = None,
    *,
    on_commit: Callable[[str, list[Word]], Awaitable[None]] | None = None,
    silence_cut_overlap: bool = True,
    min_utterance_seconds: float = MIN_DECODE_S,
    partial_budget: float | None = None,
    display_decode: Callable[[NDArray[np.float32], float], Hypothesis] | None = None,
    timestamp_granularity: str | None = None,
    collected_segments: list[Segment] | None = None,
    decide_seams: bool = False,
    draft_tail: bool = False,
) -> str:
    """``draft_tail`` has a draft decode only what the words it already froze
    leave it (see [`Drafts`]), for an engine whose decode cost grows with the
    window; the default decodes the whole uncommitted window every tick.

    ``decide_seams`` withholds the mark a pause cut's region ends on and
    decides it, with the next region's first word's capital, by one more
    decode across the cut (see [`_join_seam`]): for a decoder that guesses
    a full stop at the end of every region it hears alone (Parakeet).

    ``display_decode``, if given, decodes the passes that only feed the
    unstable display (a chunked strategy's partials), so a decode can skip
    work that matters only for what is committed.

    ``on_commit`` receives each committed text with its words instead of
    the wire (deferred presentation). ``silence_cut_overlap=False`` retires a
    pause cut without overlap, as murmure does: its trailing silence means no
    word straddles it, so only forced cuts keep audio to deduplicate.
    ``min_utterance_seconds`` is the shortest utterance worth a decode.
    ``partial_budget`` overrides [`PARTIAL_BUDGET`]."""
    # Every decode in a session runs on this one thread. `asyncio.to_thread`
    # would use the event loop's default pool, which grows to min(32, cpu + 4)
    # workers even under a strictly sequential caller — a submit that lands
    # before the previous worker has released the idle semaphore spawns
    # another. Harmless at one decode per utterance; at two per second it
    # reached the cap, and since each thread takes a glibc malloc arena, RSS
    # climbed ~500 MB over a five-minute session. There is nothing to gain
    # from a wider pool: decodes here are strictly sequential and ORT already
    # parallelises inside one.
    executor = ThreadPoolExecutor(max_workers=1, thread_name_prefix="myna-decode")

    async def run_decode(samples: NDArray[np.float32], offset: float) -> Hypothesis:
        return await asyncio.get_running_loop().run_in_executor(executor, decode, samples, offset)

    shown = display_decode or decode

    async def run_display(samples: NDArray[np.float32], offset: float) -> Hypothesis:
        return await asyncio.get_running_loop().run_in_executor(executor, shown, samples, offset)

    try:
        return await _run(
            audio,
            emit,
            run_decode,
            strategy,
            cadence_seconds,
            window_cap_seconds,
            overlap_seconds,
            partial_cadence_seconds,
            partial_tail_seconds,
            telemetry=telemetry,
            on_commit=on_commit,
            silence_cut_overlap=silence_cut_overlap,
            min_utterance_seconds=min_utterance_seconds,
            partial_budget=partial_budget,
            run_display=run_display,
            timestamp_granularity=timestamp_granularity,
            collected_segments=collected_segments,
            decide_seams=decide_seams,
            draft_tail=draft_tail,
        )
    finally:
        executor.shutdown(wait=False)


async def _run(
    audio: AsyncIterator[PcmChunk],
    emit: EventSink,
    run_decode: Callable[[NDArray[np.float32], float], Awaitable[Hypothesis]],
    strategy: LocalAgreement | SilenceCut,
    cadence_seconds: float,
    window_cap_seconds: float,
    overlap_seconds: float,
    partial_cadence_seconds: float | None,
    partial_tail_seconds: float | None,
    telemetry: StreamingTelemetry | None = None,
    on_commit: Callable[[str, list[Word]], Awaitable[None]] | None = None,
    silence_cut_overlap: bool = True,
    min_utterance_seconds: float = MIN_DECODE_S,
    partial_budget: float | None = None,
    run_display: Callable[[NDArray[np.float32], float], Awaitable[Hypothesis]] | None = None,
    timestamp_granularity: str | None = None,
    collected_segments: list[Segment] | None = None,
    decide_seams: bool = False,
    draft_tail: bool = False,
) -> str:
    # perf T03: additive, outside the commit/alignment logic below -- with
    # telemetry=None (every production call today) this is one branch per
    # decode and costs nothing.
    return await _StreamingRun(
        audio,
        emit,
        run_decode,
        strategy,
        cadence_seconds,
        window_cap_seconds,
        overlap_seconds,
        partial_cadence_seconds,
        partial_tail_seconds,
        telemetry,
        on_commit,
        silence_cut_overlap,
        min_utterance_seconds,
        partial_budget,
        run_display,
        timestamp_granularity,
        collected_segments,
        decide_seams,
        draft_tail,
    ).run()


class _StreamingRun:
    """Per-session state shared by commit, cut, partial and cadence paths."""

    def __init__(
        self,
        audio: AsyncIterator[PcmChunk],
        emit: EventSink,
        run_decode: Callable[[NDArray[np.float32], float], Awaitable[Hypothesis]],
        strategy: LocalAgreement | SilenceCut,
        cadence_seconds: float,
        window_cap_seconds: float,
        overlap_seconds: float,
        partial_cadence_seconds: float | None,
        partial_tail_seconds: float | None,
        telemetry: StreamingTelemetry | None = None,
        on_commit: Callable[[str, list[Word]], Awaitable[None]] | None = None,
        silence_cut_overlap: bool = True,
        min_utterance_seconds: float = MIN_DECODE_S,
        partial_budget: float | None = None,
        run_display: Callable[[NDArray[np.float32], float], Awaitable[Hypothesis]] | None = None,
        timestamp_granularity: str | None = None,
        collected_segments: list[Segment] | None = None,
        decide_seams: bool = False,
        draft_tail: bool = False,
    ) -> None:
        self.audio = audio
        self.emit = emit
        self.run_decode = run_decode
        self.strategy = strategy
        self.cadence_seconds = cadence_seconds
        self.window_cap_seconds = window_cap_seconds
        self.overlap_seconds = overlap_seconds
        self.partial_cadence_seconds = partial_cadence_seconds
        self.partial_tail_seconds = partial_tail_seconds
        self.telemetry = telemetry
        self.on_commit = on_commit
        self.silence_cut_overlap = silence_cut_overlap
        self.min_utterance_seconds = min_utterance_seconds
        self.partial_budget = partial_budget
        self.run_display = run_display
        self.timestamp_granularity = timestamp_granularity
        self.collected_segments = collected_segments
        self.decide_seams = decide_seams
        self.session_t0 = time.perf_counter() if self.telemetry is not None else 0.0
        self.budget = PARTIAL_BUDGET if self.partial_budget is None else self.partial_budget
        self.window = RollingWindow(self.window_cap_seconds, self.overlap_seconds)
        self.committed: list[str] = []
        self.committed_through = 0.0  # text-commit watermark, word-timestamp seconds
        self.committed_word_texts: list[str] = []  # dedupe history, bounded to _OVERLAP_LOOKBACK
        self.segment_index = 0
        self.last_hyp: Hypothesis | None = None
        self.last_unstable = ""
        self.last_decode_end = 0.0
        self.last_partial_wall = 0.0  # what the next tick is expected to cost
        self.idle_at: float | None = None  # wall time the queue was last empty
        self.idle_end = 0.0  # audio ingested by then
        self.seam: tuple[str, str] | None = None
        self.seam_audio: tuple[NDArray[np.float32], int, int] | None = None
        self.seam_guess: tuple[str, int, list[Word]] | None = None
        self.drafts = Drafts() if draft_tail else None

    async def timed_decode(
        self, samples: NDArray[np.float32], offset: float, kind: str
    ) -> Hypothesis:
        run = (
            self.run_display
            if kind in ("partial", "seam") and self.run_display is not None
            else self.run_decode
        )
        with _frame(f"decode:{kind}"), zone(f"decode.{kind}"):
            if self.telemetry is None:
                return await run(samples, offset)
            t0 = time.perf_counter()
            hyp = await run(samples, offset)
            self.telemetry.record(kind, len(samples) / RATE, time.perf_counter() - t0)
            return hyp

    async def draft(self) -> list[Word] | None:
        """The words a draft shows: the window decoded from the last frozen
        word on (the whole of it under a tail cap, which trades the head away
        by design), or ``None`` for nothing to show this tick."""
        if self.partial_tail_seconds or self.drafts is None:
            return await _chunked_partial(
                self.window,
                functools.partial(self.timed_decode, kind="partial"),
                self.fresh_words,
                self.partial_tail_seconds,
            )
        first = self.drafts.first_sample(self.window)
        if first is None:
            offset, samples = self.window.start, self.window.samples()
        else:
            offset, samples = first / RATE, self.window.samples(first=first)
        hyp = await self.timed_decode(samples, offset, "partial")
        if not hyp.words:
            return None
        shown = self.drafts.stitch(list(hyp.words), self.window.end)
        return self.fresh_words(shown) or None

    async def emit_committed(self, text: str, words: list[Word]) -> None:
        segs = words_to_segments(words, text, self.timestamp_granularity)
        if self.collected_segments is not None and segs:
            self.collected_segments.extend(segs)
        if self.on_commit is not None:
            await self.on_commit(text, words)
        else:
            await self.emit(
                TranscriptionFinal(
                    text=text,
                    segments=segs,
                    disposition=Disposition.COMMITTED,
                    segment_index=self.segment_index,
                )
            )
        self.committed.append(text)
        self.committed_word_texts.extend(_norm(w.text) for w in words)
        del self.committed_word_texts[:-_OVERLAP_LOOKBACK]
        self.segment_index += 1

    async def emit_unstable(self, text: str) -> None:
        if text and text != self.last_unstable:
            await self.emit(TranscriptionFinal(text=text, disposition=Disposition.UNSTABLE))
            self.last_unstable = text

    def fresh_words(self, words: list[Word]) -> list[Word]:
        """Overlap dedupe (I2) — see module-level [`_drop_committed`]. A window
        holding no already-processed audio has nothing to deduplicate."""
        if self.window.retained_start >= self.window.processed_through:
            return words
        return _drop_committed(words, self.committed_word_texts, self.committed_through)

    async def seam_decode(self, fresh: list[Word]) -> list[Word]:
        """Decode the audio either side of the last cut: what came before it,
        kept at the cut, and this region up to a little past its first words.
        Only its punctuation and casing are read, so it is a display decode:
        a region the model reads as nothing would otherwise run the whole
        retry ladder for a mark the commit already has."""
        if self.seam_audio is None:
            return []
        before, start, cut = self.seam_audio
        heard = fresh[:SEAM_WORDS]
        through = to_samples(heard[-1].end + 0.3)
        guess, self.seam_guess = self.seam_guess, None
        text = _norm("".join(w.text for w in heard))
        if guess is not None and guess[0] == text and abs(guess[1] - through) <= to_samples(0.1):
            return guess[2]
        after = self.window.samples(first=cut, end=through)
        hyp = await self.timed_decode(np.concatenate([before, after]), start / RATE, "seam")
        return list(hyp.words)

    async def guess_seam(self, words: list[Word]) -> None:
        """Decode a seam while the speaker is still talking, from the words a
        draft shows, so the commit at the end finds it done. The commit uses it
        only when its own first words are the same and end within a tenth of a
        second of them; otherwise it decodes the seam itself."""
        if self.seam is None or self.seam_audio is None or self.seam_guess is not None:
            return
        if len(words) < SEAM_WORDS:
            return
        before, start, cut = self.seam_audio
        heard = words[:SEAM_WORDS]
        through = to_samples(heard[-1].end + 0.3)
        if through > self.window.received:
            return
        after = self.window.samples(first=cut, end=through)
        hyp = await self.timed_decode(np.concatenate([before, after]), start / RATE, "seam")
        self.seam_guess = (_norm("".join(w.text for w in heard)), through, list(hyp.words))

    async def commit(self, words: tuple[Word, ...] | list[Word], *, at_cut: bool = False) -> bool:
        """Commit what ``words`` adds. At a cut the last word's mark waits for
        the next commit, which decides it from a decode across the cut."""
        fresh = self.fresh_words(list(words))
        mark = ""
        if fresh and self.seam is not None:
            if self.seam_audio is None:
                raise AssertionError("Invariant failed: seam_audio is not None")
            heard = await self.seam_decode(fresh)
            mark, fresh = _join_seam(self.seam, fresh, heard, self.seam_audio[2] / RATE)
            self.seam = None
        else:
            fresh = _continue_sentence(fresh, self.committed)
        if fresh and at_cut and self.decide_seams:
            fresh, self.seam = _withhold(fresh)
        text = mark + _join_natural(fresh)
        if text:
            await self.emit_committed(_utterance_edge(text, not self.committed), fresh)
        return bool(text)

    async def close_seam(self) -> None:
        """No decode heard past the last cut: its own mark stands."""
        if self.seam is not None and self.seam[1]:
            await self.emit_committed(self.seam[1], [])
        self.seam = None

    async def cut_region(self, cut: int, *, forced: bool, keep_overlap: bool) -> None:
        """Decode [start, cut) once, commit it and retire it (chunked).

        A cut that keeps overlap holds back the words the next region decodes
        again - at a pause cut only those starting in its last TAIL_GUARD_S,
        which the next region hears with context - and stops the text
        watermark at the last word it committed, so the next region can still
        commit a word this decode missed: the VAD can cut at a gap too short
        to be silence to the decoder. A cut without overlap commits all."""
        hyp = await self.timed_decode(self.window.samples(end=cut), self.window.start, "commit")
        if self.decide_seams:
            context = max(self.window.retained_start, cut - to_samples(SEAM_CONTEXT_S))
            self.seam_audio = (self.window.samples(first=context, end=cut), context, cut)
            self.seam_guess = None
        if not keep_overlap:
            await self.commit(hyp.words, at_cut=True)
            self.committed_through = max(self.committed_through, cut / RATE)
        else:
            held = self.window.overlap if forced else to_samples(TAIL_GUARD_S)
            retain_from = max(self.window.retained_start, cut - held)
            decision = boundary_commit(hyp, cut / RATE, retain_from / RATE)
            if decision is not None:
                await self.commit(decision.commit_words, at_cut=True)
                self.committed_through = max(self.committed_through, decision.commit_end)
        self.window.retire(cut, keep_overlap=keep_overlap)
        self.last_unstable = ""  # I4: the commit resolves the epoch
        self.last_partial_wall = 0.0  # the window shrank; its cost estimate is stale
        if self.drafts is not None:
            self.drafts.reset()

    async def force_boundary(self) -> None:
        """The window is full and audio is still waiting: final-process the
        whole window, then retire it keeping only the overlap."""
        cut = self.window.received
        if isinstance(self.strategy, SilenceCut):
            self.strategy.mark_cut(cut / RATE)
            await self.cut_region(cut, forced=True, keep_overlap=True)
            return
        hyp = await self.timed_decode(self.window.samples(), self.window.start, "commit")
        decision = self.strategy.boundary_commit(
            hyp, cut / RATE, (cut - self.window.overlap) / RATE
        )
        if decision is not None:
            if await self.commit(decision.commit_words):
                self.last_unstable = ""
            self.committed_through = max(self.committed_through, decision.commit_end)
        self.last_hyp = None
        self.window.retire(cut)

    async def fill(self, chunk: PcmChunk) -> bool:
        pending = memoryview(chunk.data)
        cut_taken = False
        while True:
            pending = pending[self.window.fill(pending) :]
            if isinstance(self.strategy, SilenceCut):
                while True:
                    unscanned = self.strategy.unscanned_offset(self.window.start)
                    cut = self.strategy.observe(
                        self.window.samples(first=self.window.retained_start + unscanned),
                        self.window.start,
                        self.window.end,
                        offset=unscanned,
                    )
                    if cut is None or cut.at - self.window.start < MIN_DECODE_S:
                        break
                    if to_samples(cut.at) <= self.window.processed_through:
                        break  # a force cut no longer than the overlap
                    # Retiring without overlap is only safe where the cut is
                    # verified silence; anything else keeps the overlap that
                    # lets a word straddling the cut survive it.
                    await self.cut_region(
                        to_samples(cut.at),
                        forced=cut.forced,
                        keep_overlap=cut.forced or self.silence_cut_overlap or not cut.silent,
                    )
                    cut_taken = True
            if not pending:
                break
            await self.force_boundary()
            cut_taken = True

        return cut_taken

    def lag(self) -> float:
        """Seconds of audio waiting that the loop has not got to: wall time
        since it last found the queue empty, less the audio it has taken
        since. A source that is not live (a file) never waits, so it is only
        behind when decoding is slower than the audio, as live would be."""
        if self.idle_at is None:
            return 0.0
        return time.perf_counter() - self.idle_at - (self.window.end - self.idle_end)

    async def catch_up(self) -> bool:
        """Past BEHIND_S behind, no tick: take in the audio that is waiting
        first, and commit the last hypothesis as it stands, retiring the
        window to it. Nothing is decoded: a tick is what put the session
        behind, and a tick every cadence of audio would only add to it."""
        if self.lag() <= BEHIND_S:
            return False
        hyp, self.last_hyp = self.last_hyp, None
        cut = self.last_decode_end
        self.last_decode_end = self.window.end
        decision = hyp and boundary_commit(hyp, cut, cut - self.window.overlap / RATE)
        if decision:
            if await self.commit(decision.commit_words):
                self.last_unstable = ""
            self.committed_through = max(self.committed_through, decision.commit_end)
            self.window.retire(to_samples(cut))
        return True

    async def next_chunk(self, chunks: AsyncIterator[PcmChunk]) -> PcmChunk | None:
        asked = time.perf_counter()
        try:
            chunk = await anext(chunks)
        except StopAsyncIteration:
            return None
        if time.perf_counter() - asked > IDLE_S:
            self.idle_at = None  # set once the chunk is in the window
        return chunk

    async def run(self) -> str:
        chunks = aiter(self.audio)
        while (chunk := await self.next_chunk(chunks)) is not None:
            cut_taken = await self.fill(chunk)
            if self.idle_at is None:
                self.idle_at = time.perf_counter()
                self.idle_end = self.window.end

            if isinstance(self.strategy, SilenceCut):
                if cut_taken:
                    continue
                spacing = self.partial_cadence_seconds or self.cadence_seconds
                if self.partial_cadence_seconds and self.budget > 0:
                    spacing = max(
                        spacing, self.last_partial_wall / self.budget
                    )  # see PARTIAL_BUDGET
                if self.window.end - self.last_decode_end >= spacing:
                    self.last_decode_end = self.window.end
                    if self.partial_cadence_seconds and self.window.window_seconds >= MIN_DECODE_S:
                        tick_t0 = time.perf_counter()
                        words = await self.draft()
                        self.last_partial_wall = time.perf_counter() - tick_t0
                        mark = ""
                        if words and self.seam is not None:
                            mark, shown = _join_seam(self.seam, words, [], 0.0)
                        else:
                            shown = _continue_sentence(words, self.committed) if words else []
                        joined = mark + _join_natural(shown)
                        text = _utterance_edge(joined, not self.committed) if shown else ""
                        if text:
                            await self.emit_unstable(text)
                        else:
                            await self.emit(TranscriptionProgress())
                        if words:
                            await self.guess_seam(words)
                    else:
                        await self.emit(TranscriptionProgress())  # liveness on quiet ticks
                continue

            # tick on cadence
            if self.window.end - self.last_decode_end < self.cadence_seconds:
                continue
            if await self.catch_up():
                continue
            self.last_decode_end = self.window.end
            hyp = await self.timed_decode(self.window.samples(), self.window.start, "tick")
            decision = self.strategy.commit_rule(self.last_hyp, hyp, self.window.end)
            self.last_hyp = hyp
            produced = False
            if decision is not None and decision.commit_end > self.committed_through:
                if await self.commit(decision.commit_words):
                    self.last_unstable = ""  # I4: commit clears unstable
                    produced = True
                # Retire the agreed audio even when every word was a duplicate.
                self.committed_through = decision.commit_end
                self.window.retire(to_samples(decision.commit_end))
            before = self.last_unstable
            # Unstable display text = the *uncommitted remainder* of the current
            # hypothesis (same overlap dedupe as commits) — never restates text a
            # previous commit already emitted, and keeps its natural leading space
            # so in-field preedit renders correctly after committed text.
            unstable_tail = _utterance_edge(
                _join_natural(self.fresh_words(hyp.words)), not self.committed
            )
            await self.emit_unstable(unstable_tail)
            produced = produced or self.last_unstable != before
            if not produced:
                await self.emit(TranscriptionProgress())  # liveness on quiet ticks

        # I5: resolve the tail. MIN_DECODE_S skips an utterance too short to be
        # worth a decode, never the remainder a cut left behind - unless that
        # remainder carries no overlap and the VAD heard nothing in it: whisper
        # and SenseVoice hallucinate on a region of pure silence.
        silent_remainder = (
            isinstance(self.strategy, SilenceCut)
            and self.window.processed_through > 0
            and self.window.retained_start >= self.window.processed_through
            and not self.strategy.heard_since_cut
        )
        if (
            self.window.received > self.window.processed_through
            and not silent_remainder
            and (
                self.window.processed_through
                or self.window.window_seconds >= self.min_utterance_seconds
            )
        ):
            hyp = await self.timed_decode(self.window.samples(), self.window.start, "commit")
            await self.commit(hyp.words)
        await self.close_seam()
        if self.telemetry is not None:
            self.telemetry.audio_seconds_ingested = self.window.end
            self.telemetry.session_seconds = time.perf_counter() - self.session_t0
        return "".join(self.committed)
