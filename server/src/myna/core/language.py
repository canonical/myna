"""The language an utterance was heard in, as an adapter reports it.

A model that tells its language says it per utterance: Whisper's detection,
SenseVoice's leading tag, Nemotron 3.5's trailing one. Parakeet v3 detects
internally but emits nothing, so its adapter names the language from its own
text (``detect_text``). Adapters set ``LanguageReport.language`` as they hear
and every committed ``final`` and the ``done`` they emit afterwards carries it.
"""

from __future__ import annotations

import dataclasses
import re

from myna.core.events import Disposition, TranscriptionDone, TranscriptionEvent, TranscriptionFinal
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

    def hear(self, tag: str | None) -> None:
        """The model heard ``tag``; an unknown or empty one changes nothing."""
        code = primary(tag)
        if code is not None:
            self.language = code

    async def __call__(self, event: TranscriptionEvent) -> None:
        language = self.language
        if language is not None:
            if isinstance(event, TranscriptionDone) and event.language is None:
                event = dataclasses.replace(event, language=language)
            elif (
                isinstance(event, TranscriptionFinal)
                and event.disposition == Disposition.COMMITTED
                and event.language is None
            ):
                event = dataclasses.replace(event, language=language)
        await self._emit(event)


# --- the language of a text -------------------------------------------------

# Function words that rarely belong to another language of the set. A text is
# in the language with the most of them, if two at least and well ahead.
_WORDS = {
    "en": "the and of to is in that it was for on are with as this have not but they from "
    "you be at or an by he she we his her there their what which would about",
    "es": "el la los las un una unos es en que de y se no por con para su al lo como pero "
    "más muy esto este esta ya también son está tiene sobre entre cuando",
    "pt": "o os as um uma é em que de e se não por com para seu ao como mas mais muito "
    "isto este esta já também são está tem sobre entre quando você uma",
    "fr": "le la les un une des est en que de et se ne pas pour avec sur au du ce cette "
    "mais plus très dans qui sont être ont aux ses leur nous vous il elle",
    "it": "il lo la i gli le un uno una è in che di e si non per con su al come ma più "
    "molto questo questa già anche sono ha nel della delle degli quando",
    "de": "der die das den dem ein eine und ist in zu von mit für auf nicht auch sich es "
    "als bei aus nach wie oder aber sind wird sehr noch nur wenn dass",
    "nl": "de het een en is in van op te dat die voor met zijn niet ook aan er maar om "
    "als bij naar nog wordt dit door over uit werd hebben heeft",
    "sv": "och i att det som en är på av för med till den har de inte om ett men var sig "
    "så kan från han hon vi ska eller också när under efter",
    "da": "og i at det som en er på af for med til den har de ikke om et men var sig så "
    "kan fra han hun vi skal eller også når under efter",
    "pl": "i w nie na to się z do że jest jak ale po co tak za od przez czy dla już "
    "tylko być który jego była są był ich tego jako",
    "cs": "a v je na se že to s z do jako ale po co tak za od pro už jen být který byl "
    "jsou jeho této nebo také když",
    "sk": "a v je na sa že to s z do ako ale po čo tak za od pre už len byť ktorý bol "
    "sú jeho tejto alebo tiež keď",
    "sl": "in v je na se da to z do kot ali po kaj tako za od pri že samo biti ki bil "
    "so njegov te tudi ko",
    "hr": "i u je na se da to s iz do kao ali po što tako za od pri već samo biti koji "
    "bio su njegov ove također kada",
    "ro": "și în este pe se că la cu din de un o nu pentru mai sau care fost sunt "
    "dar acest această foarte când sa al ale",
    "hu": "a az és hogy nem is egy meg el de van volt vagy már még csak ez azt mint "
    "ha lehet amely után között",
    "fi": "ja on ei että se oli mutta kun myös tai ovat joka kuin hän vain niin "
    "jos tämä olla mukaan sekä yli",
    "et": "ja on ei et see oli aga kui ka või ning mis kes ta nii siis kõik oma "
    "selle sest mida olla",
    "lt": "ir yra kad į su iš buvo bet kaip tai ne jis ji taip tik jau būti "
    "kuris savo arba taip pat kai",
    "lv": "un ir ka uz ar no bija bet kā tas nav viņš viņa tikai jau būt kurš savu vai arī kad",
    "mt": "il li ta u f'  ma għal mhux fil minn wara jew kif huwa hija kien dan din biss ukoll",
    "ru": "и в не на что он с как это по но они к у из за то все так его от "
    "была были быть для или при",
    "uk": "і в не на що він з як це по але вони до у із за то все так його від "
    "була були бути для або при",
    "bg": "и в не на че той с как това по но те към от за то всички така "
    "му била били да е са или при",
    "el": "και το να ο η των που στο με για δεν της στην ότι αυτό είναι ένα από "
    "τον την ως θα πολύ ή",
}
_SETS = {code: frozenset(text.replace("'", " ").split()) for code, text in _WORDS.items()}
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
    ``None`` when it is not clear: under two function words, or a runner-up
    within a third of the winner. Meant for a speech model's own output, which
    is whole sentences of one language."""
    words = [w.lower() for w in _LETTERS.findall(text)]
    if len(words) < 3:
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
    scores = sorted(((sum(w in _SETS[c] for w in words), c) for c in candidates), reverse=True)
    if not scores or scores[0][0] < 2:
        return None
    if len(scores) > 1 and scores[1][0] * 3 > scores[0][0] * 2:
        return None
    return scores[0][1]
