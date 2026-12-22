"""The language an utterance was heard in, as an adapter reports it.

A model that tells its language says it per utterance: Whisper's detection,
SenseVoice's leading tag, Nemotron 3.5's trailing one. Parakeet v3 detects
internally but emits nothing, so its adapter names the language from its own
text (``detect_text``). Adapters set ``LanguageReport.language`` as they hear
and every ``final``, drafts included, and the ``done`` they emit afterwards
carries it, so a client can route a draft before the first commit.
"""

from __future__ import annotations

import dataclasses
import re

from myna.core.events import TranscriptionDone, TranscriptionEvent, TranscriptionFinal
from myna.core.language_words import WORDS
from myna.core.transport import EventSink

_NOT_A_LANGUAGE = {"", "auto", "nospeech", "unk", "und"}


def primary(tag: str | None) -> str | None:
    """``"es-ES"``, ``"zh_CN"``, ``"Spanish"``-free: the bare lower-case code
    of a language tag, ``None`` for none or for a model's "unknown"."""
    if not tag:
        return None
    code = re.split(r"[-_]", tag.strip())[0].lower()
    return None if code in _NOT_A_LANGUAGE or not code.isalpha() else code


class LanguageReport:
    """An event sink that stamps the language its adapter last heard on the
    committed text and the terminal it forwards. One per session."""

    def __init__(self, emit: EventSink) -> None:
        self._emit = emit
        self.language: str | None = None
        self._pending: str | None = None

    def see(self, text: str, among: frozenset[str] | None = None) -> str:
        """Name the language from a window of the model's own text, and say
        what was decided. The first language needs a clear detection; a change
        from the one already held needs ``SWITCH_WORDS`` words of it twice in
        a row, since one odd window (digits, a spoken command, a name) reads as
        another language and then steers the client's steps."""
        found = detect_text(text, among)
        words = len(_LETTERS.findall(text))
        if found is None or found == self.language:
            self._pending = None
            return f"{found}, kept {self.language}"
        if self.language is None:
            self.language = found
            return f"{found}, first"
        if words >= SWITCH_WORDS and self._pending == found:
            self.language, self._pending = found, None
            return f"{found}, switched after two windows"
        self._pending = found if words >= SWITCH_WORDS else None
        return f"{found} over {words} words, kept {self.language}"

    def hear(self, tag: str | None) -> None:
        """The model heard ``tag``; an unknown or empty one changes nothing."""
        code = primary(tag)
        if code is not None:
            self.language = code

    async def __call__(self, event: TranscriptionEvent) -> None:
        language = self.language
        if (
            language is not None
            and isinstance(event, (TranscriptionDone, TranscriptionFinal))
            and event.language is None
        ):
            event = dataclasses.replace(event, language=language)
        await self._emit(event)


# --- the language of a text -------------------------------------------------

# The most frequent words of each language (``language_words``, cut from FLEURS
# by ``dev/language_words.py``), each worth the share of the languages that do
# not also have it: "que" is a little of three, "sobre" a whole of one.
_SETS: dict[str, frozenset[str]] = {}
_WEIGHT: dict[str, float] = {}


def use(lists: dict[str, list[str]]) -> None:
    """Read function words from ``lists`` instead of the shipped ones."""
    _SETS.clear()
    _WEIGHT.clear()
    _SETS.update({code: frozenset(words) for code, words in lists.items()})
    owners: dict[str, int] = {}
    for words in _SETS.values():
        for word in words:
            owners[word] = owners.get(word, 0) + 1
    _WEIGHT.update({word: 1 / n for word, n in owners.items()})


use({code: text.split() for code, text in WORDS.items()})
MIN_SCORE = 1.0
MIN_WORDS = 2
MARGIN = 0.8
# Words of another language, in two windows running, before a held one changes.
SWITCH_WORDS = 8
_LETTERS = re.compile(r"[^\W\d_]+", re.UNICODE)
_GREEK = re.compile(r"[Ͱ-Ͽ]")
_CYRILLIC = re.compile(r"[Ѐ-ӿ]")
_CYRILLIC_ONLY = {
    "uk": re.compile(r"[іїєґ]", re.I),
    "ru": re.compile(r"[ыэёъ]", re.I),
    "bg": re.compile(r"[ъщ]", re.I),
}


def detect_text(text: str, among: frozenset[str] | None = None) -> str | None:
    """The language of ``text`` among the ones listed here (and ``among``),
    ``None`` when it is not clear: under two of its words, or one word's worth of evidence, or a
    runner-up within two thirds of the winner. Meant for a speech model's own
    output, which is whole sentences of one language."""
    words = [w.lower() for w in _LETTERS.findall(text)]
    if not words:
        return None
    candidates = set(_SETS) if among is None else set(_SETS) & set(among)
    if not candidates:
        return None
    letters = sum(len(w) for w in words)
    greek = len(_GREEK.findall(text)) / max(letters, 1)
    cyrillic = len(_CYRILLIC.findall(text)) / max(letters, 1)
    if greek > 0.5:
        candidates &= {"el"}
    elif cyrillic > 0.5:
        candidates &= {"ru", "uk", "bg"}
        marked = [c for c, mark in _CYRILLIC_ONLY.items() if c in candidates and mark.search(text)]
        if len(marked) == 1:
            return marked[0]
    else:
        candidates -= {"el", "ru", "uk", "bg"}
    scores = sorted(
        ((sum(_WEIGHT[w] for w in words if w in _SETS[c]), c) for c in candidates), reverse=True
    )
    if not scores or scores[0][0] < MIN_SCORE:
        return None
    if sum(w in _SETS[scores[0][1]] for w in words) < MIN_WORDS:
        return None
    if len(scores) > 1 and scores[1][0] > scores[0][0] * MARGIN:
        return None
    return scores[0][1]
