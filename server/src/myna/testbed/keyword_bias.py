"""Contextual biasing toward a session's keywords in a greedy transducer decode.

Each keyword is spelt in the model's own subwords, every segmentation the
vocabulary allows, from a word start (and capitalised, for a sentence start).
The spellings form a character-prefix automaton over token ids, Aho-Corasick
style, so a match survives any segmentation the decoder picks and a broken
match falls back to the longest suffix still matching instead of boosting on.

A token that extends a match earns a bonus per keyword character it spells,
so the one-letter pieces every word could start with earn little and a piece
that commits to the keyword earns most. The bonus only re-ranks non-blank
tokens: the decoder calls `rerank` only when its own choice is not blank.

After the decode, `correct` rewrites a word that is a keyword but for accents
and case to the keyword as written, and so a run of words that spell one
together, and an unsure word a near miss of one to it (murmure's
post-correction, gated on the model's confidence).
"""

from __future__ import annotations

import re
import unicodedata
from collections.abc import Callable, Sequence
from itertools import pairwise

import numpy as np
from numpy.typing import NDArray

# Logit bonus per keyword character a token spells. Tuned on half the frozen
# keyword set (server/.kb/model-evaluation.md has the curve): recall rises
# through 3.0 with no false hits, and past 3.5 false hits and WER climb.
BOOST_PER_CHAR = 3.0

ROOT = 0

# A word the decoder was less sure of than this (its least likely token's
# softmax probability, before any bonus) may be corrected to a keyword it
# nearly spells. Measured 2026-10-13 (server/.kb/model-evaluation.md): false
# hits hold flat up to 0.8 and climb past it.
CORRECT_BELOW_CONFIDENCE = 0.8

# murmure's distances: one edit under eight letters, two from eight. Two edits
# on a shorter word reach ordinary words. Under five letters only one vowel
# swapped for another is a candidate ("Evan" for "Evyn"): any edit at four
# letters spiked false hits, and a different consonant is a different name.
_CORRECT_MIN_LETTERS = 5
_CORRECT_SHORT_LETTERS = 4
# At four letters the decoder must be this unsure: on the keyword tier "done"
# (0.55) became the distractor "Dene" at the common gate.
_SHORT_BELOW_CONFIDENCE = 0.5
_VOWELS = frozenset("aeiouy")
_CORRECT_TWO_EDITS_LETTERS = 8

# A keyword shorter than this is a candidate one edit away at most: with two,
# "mien" and "Tait" matched "in", "was", "at" and "that" in most segments.
_NEAR_TWO_EDITS_LETTERS = 6

# The most words a keyword may be heard split into.
_JOIN_WORDS = 3

# Shorter sounds are shared by too many words to be taken for a keyword.
_SOUND_MIN_LETTERS = 4

_WORD = re.compile(r"(\s*)(\W*?)([^\W\d_]+(?:'[^\W\d_]+)*)(\W*)", re.DOTALL)

_SPECIAL = re.compile(r"<.+>")


# A keyword list in a Whisper prompt breaks long decodes when it is long
# (server/.kb/model-evaluation.md), so only the first few keywords go in.
PROMPT_KEYWORDS = 8


def prompt_with_keywords(prompt: str | None, keywords: Sequence[str]) -> str | None:
    """``prompt`` followed by the first `PROMPT_KEYWORDS` of ``keywords``, a
    comma-separated list a decoder reads as previous text; ``prompt`` as it
    is when there are none."""
    listed = ", ".join(_text(k) for k in keywords[:PROMPT_KEYWORDS] if _text(k))
    if not listed:
        return prompt
    return f"{prompt.strip()} {listed}." if prompt and prompt.strip() else f"{listed}."


def _text(keyword: str) -> str:
    """``keyword`` with its whitespace collapsed to single spaces."""
    return " ".join(keyword.split())


def _spellings(keywords: Sequence[str]) -> list[str]:
    return list(
        dict.fromkeys(
            spelling
            for text in map(_text, keywords)
            if text
            for spelling in (" " + text, " " + text[0].upper() + text[1:])
        )
    )


def _segments(spelling: str, pieces: dict[str, int]) -> list[tuple[int, int, int]]:
    """(start, end, token id) for every piece on some complete tokenisation of
    ``spelling``; empty when the vocabulary cannot spell it."""
    n = len(spelling)
    edges = [
        (i, j, pieces[spelling[i:j]])
        for i in range(n)
        for j in range(i + 1, n + 1)
        if spelling[i:j] in pieces
    ]
    reached = {0}
    for i, j, _ in edges:
        if i in reached:
            reached.add(j)
    finishing = {n}
    for i, j, _ in reversed(edges):
        if j in finishing:
            finishing.add(i)
    return [(i, j, t) for i, j, t in edges if i in reached and j in finishing]


def _fold(text: str) -> str:
    decomposed = unicodedata.normalize("NFKD", text)
    return "".join(c for c in decomposed if not unicodedata.combining(c)).casefold()


def _edits(a: str, b: str) -> int:
    previous = list(range(len(b) + 1))
    for i, x in enumerate(a, 1):
        current = [i]
        for j, y in enumerate(b, 1):
            current.append(min(previous[j] + 1, current[j - 1] + 1, previous[j - 1] + (x != y)))
        previous = current
    return previous[-1]


def _edits_within(a: str, b: str, limit: int) -> bool:
    """Whether ``a`` is at most ``limit`` edits from ``b``: the edit distance
    restricted to the band the limit allows, stopping once a row exceeds it.
    The candidate filter runs it for every word run against every keyword."""
    if abs(len(a) - len(b)) > limit:
        return False
    big = limit + 1
    previous = [j if j <= limit else big for j in range(len(b) + 1)]
    for i, x in enumerate(a, 1):
        lo, hi = max(1, i - limit), min(len(b), i + limit)
        current = [big] * (len(b) + 1)
        if i <= limit:
            current[0] = i
        for j in range(lo, hi + 1):
            current[j] = min(
                previous[j] + 1, current[j - 1] + 1, previous[j - 1] + (x != b[j - 1]), big
            )
        if min(current[max(0, lo - 1) : hi + 1]) > limit:
            return False
        previous = current
    return previous[len(b)] <= limit


class KeywordCorrector:
    """A session's one-word keywords by folded spelling: rewrites a decoded
    word that is a keyword but for accents and case, words that spell one
    together, and an unsure near miss. Needs no model vocabulary, so any
    backend that reports word confidences can use it."""

    def __init__(self, spellings: dict[str, str]) -> None:
        self._spellings = spellings

    @property
    def keywords(self) -> tuple[str, ...]:
        """The one-word keywords, as written."""
        return tuple(self._spellings.values())

    def corrections(
        self, words: Sequence[str], confidences: Sequence[float]
    ) -> list[tuple[int, int, str]]:
        """(first word, end word, replacement) for each run of ``words`` to
        rewrite; ``confidences`` are each word's least likely token's."""
        out: list[tuple[int, int, str]] = []
        i = 0
        while i < len(words):
            span, replaced = 1, None
            for n in (_JOIN_WORDS, 2):
                replaced = self._joined(list(words[i : i + n])) if i + n <= len(words) else None
                if replaced is not None:
                    span = n
                    break
            if replaced is None:
                replaced = self._corrected(words[i], confidences[i])
            if replaced is not None:
                out.append((i, i + span, replaced))
            i += span
        return out

    def correct(
        self, tokens: list[str], timestamps: list[float], confidences: list[float]
    ) -> tuple[list[str], list[float]]:
        """``tokens`` with each corrected word folded into one token, timed
        at its first. ``confidences`` are the tokens' unboosted probabilities."""
        starts = [i for i, token in enumerate(tokens) if i == 0 or token.startswith(" ")]
        bounds = list(pairwise([*starts, len(tokens)]))
        words = ["".join(tokens[a:b]) for a, b in bounds]
        word_confidences = [min(confidences[a:b]) for a, b in bounds]
        out_tokens: list[str] = []
        out_times: list[float] = []
        done = 0
        for first, end, replaced in self.corrections(words, word_confidences):
            for a, b in bounds[done:first]:
                out_tokens += tokens[a:b]
                out_times += timestamps[a:b]
            out_tokens.append(replaced)
            out_times.append(timestamps[bounds[first][0]])
            done = end
        for a, b in bounds[done:]:
            out_tokens += tokens[a:b]
            out_times += timestamps[a:b]
        return out_tokens, out_times

    def _joined(self, words: list[str]) -> str | None:
        """``words`` as the one keyword their letters spell together: the
        decoder wrote "pulse audio" for "PulseAudio". Only the first may open
        with punctuation and only the last close with it."""
        matches = [_WORD.fullmatch(word) for word in words]
        if not all(matches):
            return None
        parts = [match.groups() for match in matches if match]
        if any(part[1] for part in parts[1:]) or any(part[3] for part in parts[:-1]):
            return None
        keyword = self._spellings.get("".join(_fold(part[2]) for part in parts))
        if keyword is None:
            return None
        space, before, core, _ = parts[0]
        if keyword.islower() and core[0].isupper():
            keyword = keyword[0].upper() + keyword[1:]
        return space + before + keyword + parts[-1][3]

    def _corrected(self, word: str, confidence: float) -> str | None:
        match = _WORD.fullmatch(word)
        if match is None:
            return None
        space, before, core, after = match.groups()
        folded = _fold(core)
        keyword = self._spellings.get(folded)
        if keyword is None and _possessive_stem(core) in self._spellings:
            return None
        if keyword is None and confidence < CORRECT_BELOW_CONFIDENCE:
            keyword = self._nearest(folded)
            if len(folded) == _CORRECT_SHORT_LETTERS and confidence >= _SHORT_BELOW_CONFIDENCE:
                keyword = None
        if keyword is None or keyword == core:
            return None
        if keyword.islower() and core[0].isupper():
            keyword = keyword[0].upper() + keyword[1:]
        return space + before + keyword + after

    def _nearest(self, folded: str) -> str | None:
        """The one keyword strictly closest to ``folded`` within its reach."""
        if len(folded) == _CORRECT_SHORT_LETTERS:
            return self._nearest_short(folded)
        if len(folded) < _CORRECT_MIN_LETTERS:
            return None
        reach = 2 if len(folded) >= _CORRECT_TWO_EDITS_LETTERS else 1
        best: list[str] = []
        best_edits = reach
        for spelling, keyword in self._spellings.items():
            if abs(len(spelling) - len(folded)) > reach:
                continue
            edits = _edits(folded, spelling)
            if edits > reach:
                continue
            if edits < best_edits or not best:
                best, best_edits = [keyword], edits
            elif edits == best_edits:
                best.append(keyword)
        return best[0] if len(best) == 1 else None

    def _nearest_short(self, folded: str) -> str | None:
        """The one four-letter keyword ``folded`` spells but for one vowel."""
        best = [
            keyword
            for spelling, keyword in self._spellings.items()
            if len(spelling) == len(folded) and _one_vowel_apart(folded, spelling)
        ]
        return best[0] if len(best) == 1 else None


def _one_vowel_apart(a: str, b: str) -> bool:
    apart = [(x, y) for x, y in zip(a, b, strict=True) if x != y]
    return len(apart) == 1 and apart[0][0] in _VOWELS and apart[0][1] in _VOWELS


class KeywordBias(KeywordCorrector):
    """A session's keywords as a match automaton over token ids. States are
    ints, `ROOT` is no match in progress; built once per session and shared by
    every decode in it."""

    def __init__(
        self,
        prefixes: list[str],
        children: list[dict[int, int]],
        complete: set[int],
        bonus: NDArray[np.float64],
        spellings: dict[str, str],
    ) -> None:
        super().__init__(spellings)
        self._children = children
        self._complete = frozenset(complete)
        self._bonus = bonus
        index = {prefix: state for state, prefix in enumerate(prefixes)}
        # Longest first: the proper suffixes that are match prefixes (so they
        # start a word, as every prefix does), down to the root.
        self._fallback = [
            [index[p[k:]] for k in range(1, len(p) + 1) if p[k:] in index] for p in prefixes
        ]
        # Filled per state as the decode visits it: most states never are.
        self._offers: dict[int, tuple[NDArray[np.intp], NDArray[np.float64]]] = {}

    def complete(self, state: int) -> bool:
        return state in self._complete

    def _offer(self, state: int) -> tuple[NDArray[np.intp], NDArray[np.float64]]:
        """Token ids that extend a match from ``state`` (its own continuations,
        its fallbacks', and every keyword's first piece), with their bonuses."""
        offer = self._offers.get(state)
        if offer is None:
            chain = [state, *self._fallback[state]]
            ids = np.fromiter(
                dict.fromkeys(t for s in chain for t in self._children[s]), dtype=np.intp
            )
            offer = self._offers[state] = (ids, self._bonus[ids])
        return offer

    def rerank(
        self, state: int, logits: NDArray[np.float32], token: int, *, rival: bool = False
    ) -> int:
        """``token`` (the decoder's non-blank argmax over ``logits``), or the
        candidate whose boosted logit strictly beats it. A ``rival`` is never
        ``token`` itself."""
        ids, bonus = self._offer(state)
        scores = logits[ids] + bonus
        if rival:
            scores = np.where(ids == token, -np.inf, scores)
        best = int(np.argmax(scores))
        return int(ids[best]) if scores[best] > logits[token] else token

    def advance(self, state: int, token: int) -> tuple[int, bool]:
        """The state after emitting ``token``, and whether it extended the
        match in progress (rather than falling back or starting over)."""
        child = self._children[state].get(token)
        if child is not None:
            return child, True
        for fallback in self._fallback[state]:
            child = self._children[fallback].get(token)
            if child is not None:
                return child, False
        return ROOT, False


def keyword_bias(
    keywords: Sequence[str],
    vocab: Sequence[str],
    blank: int,
    *,
    boost_per_char: float = BOOST_PER_CHAR,
) -> KeywordBias | None:
    """The automaton for ``keywords`` over ``vocab`` (token text with the
    word-start marker as a space), or None when none of them can be spelt."""
    pieces: dict[str, int] = {}
    for token_id, piece in enumerate(vocab):
        if piece and token_id != blank and not _SPECIAL.fullmatch(piece):
            pieces.setdefault(piece, token_id)
    prefixes = [""]
    index = {"": ROOT}
    children: list[dict[int, int]] = [{}]
    complete: set[int] = set()

    def state_of(prefix: str) -> int:
        if prefix not in index:
            index[prefix] = len(prefixes)
            prefixes.append(prefix)
            children.append({})
        return index[prefix]

    for spelling in _spellings(keywords):
        segments = _segments(spelling, pieces)
        for i, j, token_id in segments:
            children[state_of(spelling[:i])][token_id] = state_of(spelling[:j])
        if segments:
            complete.add(index[spelling])
    if len(prefixes) == 1:
        return None
    chars = np.array([max(1, len(piece.strip())) for piece in vocab])
    return KeywordBias(prefixes, children, complete, boost_per_char * chars, _one_word(keywords))


def _one_word(keywords: Sequence[str]) -> dict[str, str]:
    spellings: dict[str, str] = {}
    for keyword in keywords:
        text = _text(keyword)
        if text and " " not in text:
            spellings.setdefault(_fold(text), text)
    return spellings


def keyword_corrector(keywords: Sequence[str]) -> KeywordCorrector | None:
    """The corrector for ``keywords``, or None when none is one word."""
    spellings = _one_word(keywords)
    return KeywordCorrector(spellings) if spellings else None


def _letters(text: str) -> str:
    return "".join(ch for ch in text if ch.isalpha())


def _sound(word: str) -> str:
    """A rough spelling of how non-rhotic English says ``word``: y as i, a
    doubled letter once, and a closing -er, -or, -ar, -ah or -nia as -a."""
    sound = re.sub(r"(.)\1+", r"\1", _fold(_letters(word)).replace("y", "i"))
    return re.sub(r"(?:er|or|ar|ah|(?<=n)ia)$", "a", sound)


def _keyword_sound(keyword: str) -> str | None:
    """``keyword``'s `_sound` if it closes on the "a" sound and is long enough
    to have sound-alikes, else None."""
    sound = _sound(keyword)
    return sound if len(sound) >= _SOUND_MIN_LETTERS and sound.endswith("a") else None


def sounds_like(words: Sequence[str], keyword: str) -> bool:
    """Whether ``words`` is one word another way of writing ``keyword``'s
    sound: "miner", "minor" and "mina" for "Myna", all too many edits or too
    short for the spelling to admit. Only for a keyword closing on that "a"
    sound, and never for a split run: "mine a" stays as heard."""
    if len(words) != 1:
        return False
    sound = _keyword_sound(keyword)
    return sound is not None and _sound(words[0]) == sound


_POSSESSIVE = re.compile(r"[^\w]*(\w+)['\u2019]s\W*")


def _possessive_stem(word: str) -> str | None:
    """The folded letters of ``word`` before its 's, or None without one."""
    match = _POSSESSIVE.fullmatch(word)
    return _fold(_letters(match.group(1))) if match else None


def near_misses(words: Sequence[str], keywords: Sequence[str]) -> list[tuple[int, int, str]]:
    """(first word, end word, keyword) for each run of one to three ``words``
    a one-word keyword could have been heard as: one word within ~40% edits
    of it (one under six letters), or words that spell it split with at most
    one edit (an exact split
    is `correct`'s join). A run holding a word that already is a keyword is
    never one. The candidates an audio score then decides, since each costs
    a model call."""
    folds: dict[str, str] = {}
    for keyword in keywords:
        text = _text(keyword)
        fold = _fold(_letters(text))
        if len(fold) >= 3 and " " not in text:
            folds.setdefault(fold, text)
    sounds = {fold: _keyword_sound(text) for fold, text in folds.items()}
    listening = any(sounds.values())
    out: list[tuple[int, int, str]] = []
    for w0 in range(len(words)):
        for count in (1, 2, 3):
            if w0 + count > len(words):
                break
            parts = [_fold(_letters(w)) for w in words[w0 : w0 + count]]
            core = "".join(parts)
            if not core or any(part in folds for part in parts):
                continue
            heard = _sound(words[w0]) if listening and count == 1 else None
            for fold, keyword in folds.items():
                if fold == core or (count == 1 and _possessive_stem(words[w0]) == fold):
                    continue
                if heard is not None and sounds[fold] == heard:
                    out.append((w0, w0 + count, keyword))
                    continue
                if abs(len(fold) - len(core)) > max(2, len(fold) // 2):
                    continue
                reach = (
                    1
                    if count > 1 or len(fold) < _NEAR_TWO_EDITS_LETTERS
                    else round(0.4 * len(fold))
                )
                if _edits_within(core, fold, reach):
                    out.append((w0, w0 + count, keyword))
    return out


# A near miss becomes the keyword when the decoder scores the text with it
# within this many nats per keyword letter of the text as decoded. Tuned on
# Whisper's frozen English tune half: past 1.0 ordinary false hits climb on
# every model (base 5 -> 10, small 2 -> 6, turbo 0 -> 1 of 8294 at 1.5).
MARGIN_PER_LETTER = 1.0
_EDGES = re.compile(r"(\s*\W*?)(\w.*\w|\w)?(\W*)", re.DOTALL)


def scored_near_misses(
    words: Sequence[str],
    keywords: Sequence[str],
    score: Callable[[list[str]], list[float]],
    editable: range | None = None,
) -> list[tuple[int, int, str]]:
    """(first, end, text) for each run of ``words`` (inside ``editable``, if
    given) to fold into a keyword: a near miss whose whole text, with the
    keyword in, ``score`` (a decoder's log-likelihood of each text, the text
    as decoded first) puts within `MARGIN_PER_LETTER` nats per letter of the
    text as decoded. Best margin first, no overlaps."""
    candidates = []
    for first, end, keyword in near_misses(words, keywords):
        if editable is not None and not (editable.start <= first and end <= editable.stop):
            continue
        match = _EDGES.fullmatch("".join(words[first:end]))
        if match is None:
            raise AssertionError("Invariant failed: match is not None")
        written = keyword
        if keyword.islower() and match.group(2) and match.group(2)[0].isupper():
            written = keyword[0].upper() + keyword[1:]
        candidates.append((first, end, match.group(1) + written + match.group(3), keyword))
    if not candidates:
        return []
    texts = ["".join(words).strip()] + [
        ("".join(words[:first]) + text + "".join(words[end:])).strip()
        for first, end, text, _ in candidates
    ]
    scores = score(texts)
    found = sorted(
        (
            ((s - scores[0]) / max(1, sum(ch.isalpha() for ch in keyword)), first, end, text)
            for (first, end, text, keyword), s in zip(candidates, scores[1:], strict=True)
        ),
        reverse=True,
    )
    taken = [False] * len(words)
    chosen = []
    for margin, first, end, text in found:
        if margin <= -MARGIN_PER_LETTER or any(taken[first:end]):
            continue
        chosen.append((first, end, text))
        taken[first:end] = [True] * (end - first)
    return chosen
