"""Say that a language cannot be followed, instead of writing nonsense.

Parakeet follows 25 languages and has no way to say it heard another one: it
writes invented text in the nearest. A language detector listens to the first
speech of a session, and when it names the same language outside Parakeet's
set twice, in two 3 s windows 3 s apart, each with a probability of at least
0.8, the session reports ``[Korean speech]`` where Parakeet would have
written words. The rule was frozen before it was tried on clips it was not
chosen on: 0 of 867 clean and 3 of 867 clips in 5 dB babble were flagged
wrongly, in 25 languages.

The words committed before the verdict (about six seconds of speech and the
detector's time) are Parakeet's own. The detector is optional: without a
model directory, or without ``faster_whisper``, nothing changes.
"""

from __future__ import annotations

import asyncio
import importlib
import logging
from collections.abc import AsyncIterator, Callable
from typing import Any

import numpy as np
from numpy.typing import NDArray

from myna.core import PcmChunk

log = logging.getLogger(__name__)

RATE = 16_000
WINDOW_S = 3.0
MIN_PROBABILITY = 0.8
# Speech starts where three seconds have half their frames this loud: a
# cue or a click is not it, and a quiet voice (an RMS of 0.02) is.
_ONSET_RMS = 0.006
_FRAME = 480
_SUSTAIN = 100
_SUSTAIN_LOUD = 50

PARAKEET_LANGUAGES = frozenset(
    [
        "bg",
        "hr",
        "cs",
        "da",
        "nl",
        "en",
        "et",
        "fi",
        "fr",
        "de",
        "el",
        "hu",
        "it",
        "lv",
        "lt",
        "mt",
        "pl",
        "pt",
        "ro",
        "sk",
        "sl",
        "es",
        "sv",
        "ru",
        "uk",
    ]
)

# What Whisper's detector names, as a person reads it.
_NAMES = {
    "ko": "Korean",
    "ja": "Japanese",
    "zh": "Chinese",
    "hi": "Hindi",
    "ar": "Arabic",
    "tr": "Turkish",
    "he": "Hebrew",
    "fa": "Persian",
    "ur": "Urdu",
    "bn": "Bengali",
    "ta": "Tamil",
    "te": "Telugu",
    "th": "Thai",
    "vi": "Vietnamese",
    "id": "Indonesian",
    "ms": "Malay",
    "no": "Norwegian",
    "nn": "Norwegian",
    "ca": "Catalan",
    "cy": "Welsh",
    "la": "Latin",
    "sq": "Albanian",
    "bs": "Bosnian",
    "sr": "Serbian",
    "is": "Icelandic",
    "ga": "Irish",
    "tl": "Tagalog",
    "sw": "Swahili",
}

# (language, probability) of one window of audio.
Detect = Callable[[NDArray[np.float32]], tuple[str, float]]


def verdict(first: tuple[str, float], second: tuple[str, float]) -> str | None:
    """The language the session cannot follow, or None."""
    (a, pa), (b, pb) = first, second
    if a == b and a not in PARAKEET_LANGUAGES and min(pa, pb) >= MIN_PROBABILITY:
        return a
    return None


def whisper_detector(model_dir: str, threads: int = 2) -> Detect:
    """Whisper's language detector from a faster-whisper model directory."""
    whisper: Any = importlib.import_module("faster_whisper")
    model: Any = whisper.WhisperModel(
        model_dir, device="cpu", compute_type="int8", cpu_threads=threads
    )

    def detect(window: NDArray[np.float32]) -> tuple[str, float]:
        language, probability, _ = model.detect_language(audio=window)
        return str(language), float(probability)

    return detect


class LanguageGuard:
    """One session's listener: feed it the audio, read ``language`` later."""

    def __init__(self, detect: Detect) -> None:
        self._detect = detect
        self._buffer = np.zeros(0, dtype=np.int16)
        self._scanned = 0
        self._loud = np.zeros(0, dtype=bool)
        self._speech_from: int | None = None
        self._started = False
        self._task: asyncio.Task[None] | None = None
        self.language: str | None = None

    @property
    def marker(self) -> str:
        name = _NAMES.get(self.language or "", (self.language or "").upper())
        return f"[{name} speech]"

    def feed(self, pcm: bytes) -> None:
        if self._started:
            return
        self._buffer = np.concatenate(
            [self._buffer, np.frombuffer(pcm[: len(pcm) // 2 * 2], dtype="<i2")]
        )
        if self._speech_from is None:
            usable = len(self._buffer) // _FRAME * _FRAME
            fresh = self._buffer[self._scanned : usable].reshape(-1, _FRAME)
            level = np.sqrt(((fresh / 32768.0) ** 2).mean(1))
            self._loud = np.concatenate([self._loud, level > _ONSET_RMS])
            self._scanned = usable
            if len(self._loud) >= _SUSTAIN:
                run = np.convolve(self._loud, np.ones(_SUSTAIN, dtype=int), "valid")
                held = np.flatnonzero(run >= _SUSTAIN_LOUD)
                if len(held):
                    first = int(held[0]) + int(np.argmax(self._loud[held[0] :]))
                    self._speech_from = first * _FRAME
        if (
            self._speech_from is not None
            and len(self._buffer) - self._speech_from >= 2 * WINDOW_S * RATE
        ):
            self._started = True
            audio = self._buffer[self._speech_from :]
            self._buffer = np.zeros(0, dtype=np.int16)
            step = int(WINDOW_S * RATE)
            self._task = asyncio.ensure_future(self._decide([audio[:step], audio[step : 2 * step]]))

    async def _decide(self, windows: list[NDArray[np.int16]]) -> None:
        def run() -> str | None:
            heard = [self._detect(w.astype(np.float32) / 32768.0) for w in windows]
            flagged = verdict(heard[0], heard[1])
            log.info(
                "language guard heard %s, %s (levels %s, from %.1f s): %s",
                heard[0],
                heard[1],
                [round(float(np.sqrt(np.mean((w / 32768.0) ** 2))), 4) for w in windows],
                (self._speech_from or 0) / RATE,
                flagged or "ok",
            )
            return flagged

        try:
            self.language = await asyncio.to_thread(run)
        except Exception:
            log.exception("language guard: the detector failed; the session goes on without it")

    async def settled(self) -> str | None:
        """The verdict, once the detector has had its say."""
        if self._task is not None:
            await self._task
        return self.language

    async def watch(self, audio: AsyncIterator[PcmChunk]) -> AsyncIterator[PcmChunk]:
        async for chunk in audio:
            self.feed(chunk.data)
            yield chunk
