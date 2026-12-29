"""Say that a language cannot be followed, instead of writing nonsense.

Parakeet follows 25 languages and has no way to say it heard another one: it
writes invented text in the nearest. A language detector listens to the first
speech of a session, and when it names the same language outside Parakeet's
set twice, in two 3 s windows 3 s apart, one with a probability of at least
0.8 and the other of at least 0.7, the session reports ``[Korean speech]``
where Parakeet would have written words. The rule was frozen before it was
tried on clips it was not chosen on: 0 of 867 clean and 3 of 867 clips in 5 dB
babble were flagged wrongly, in 25 languages. The second floor was lowered
from 0.8 to 0.7 after a Korean dictation under CI load scored 0.748 and 0.988
and passed; on 698 clips of Parakeet's languages it flags nothing more, and it
catches 5 more of 36 Japanese and Hindi clips each (see ``verdict``).

The detector is Whisper base on 7 s of mel frames, not the 30 s it was
trained on: a 3 s window padded to 30 s spent nine tenths of its time on
padding (0.33 s against 0.07 s on 4 threads), which a burst push of audio
cannot hide behind speech. Over FLEURS (875 clips of Parakeet's languages
and 96 of others, clean and in 5 dB babble) the verdict kept every catch,
71 and 56 of 96 against 71 and 57, and false flags went from 1 to 0.

The words committed before the verdict (about six seconds of speech and the
detector's time) are Parakeet's own. The detector is optional: without a
model directory, or without ``faster_whisper``, nothing changes.
"""

from __future__ import annotations

import asyncio
import json
import logging
import time
from collections.abc import AsyncIterator, Awaitable, Callable
from pathlib import Path

import numpy as np
from numpy.typing import NDArray

from myna.core import PcmChunk
from myna.core.zones import zone
from myna.testbed.language_probe import LanguageProbe

log = logging.getLogger(__name__)

RATE = 16_000
WINDOW_S = 3.0
MIN_PROBABILITY = 0.8
MIN_AGREEMENT = 0.7
# Two windows that agree on a language outside Parakeet's, one of them sure,
# the other between this and MIN_AGREEMENT, are not a verdict yet: a third
# window, centred on the seam between them, decides.
UNSURE_FLOOR = 0.5
# Audio this far ahead of the clock at the first window is a buffered push.
BURST_AHEAD_S = 1.0
# Speech starts where three seconds have half their frames within 20 dB of the
# loud ones heard so far: a cue or a click is not it, and a quiet voice is
# (recordings run from 0.001 to 0.1 RMS).
_LOUD_FRACTION = 0.1
_FLOOR_RMS = 1e-4
_FRAME = 480
_SUSTAIN = 100
_SUSTAIN_LOUD = 50

# A language heard in this many sessions in a row, with no long pause between
# them, is the one the speaker is using: the next sessions skip the detector,
# and one in PROBE_EVERY listens again, so a switch to a language Parakeet
# cannot follow is flagged within PROBE_EVERY - 1 sessions at the latest. The
# count is kept per language setting, so a speaker who switches and comes back
# keeps what was confirmed; a setting not heard for CONFIRMATION_TTL_S starts
# over.
CONFIRMED_AFTER = 3
PROBE_EVERY = 3
UNSURE_BELOW = 0.85
HOLD_S = 30.0
CONFIRMATION_TTL_S = 24 * 3600.0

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


def language_name(code: str) -> str:
    return _NAMES.get(code, code.upper())


def notice(code: str) -> str:
    """What a person is told when dictation hears ``code``."""
    return f"Parakeet cannot follow {language_name(code)}. Choose Whisper for it in Myna Settings."


# (language, probability) of one window of audio.
Detect = Callable[[NDArray[np.float32]], tuple[str, float]]


def verdict(first: tuple[str, float], second: tuple[str, float]) -> str | None:
    """The language the session cannot follow, or None.

    Two windows name it, one at 0.8 or more and the other at 0.7 or more.
    Measured on FLEURS (40 clips per language, 25 supported ones, 698
    clips clean or in 5 dB babble): at 0.8 and 0.8, 0 clean and 1 babble
    false flags; at 0.8 and 0.7 the same, with Korean 39 of 39 (clean) kept,
    Japanese 23 to 28, Chinese 32 to 34, Hindi 7 to 12; at 0.8 and 0.6
    Lithuanian (0.92, 0.63) and Maltese (0.99, 0.64) clips start to flag.
    A pair short of that at 0.5 or more on one side goes to a third window
    (see `undecided`): a Korean dictation scored 0.68 and 0.99 and passed
    unflagged.
    """
    (a, pa), (b, pb) = first, second
    if (
        a == b
        and a not in PARAKEET_LANGUAGES
        and max(pa, pb) >= MIN_PROBABILITY
        and min(pa, pb) >= MIN_AGREEMENT
    ):
        return a
    return None


def undecided(first: tuple[str, float], second: tuple[str, float]) -> bool:
    """Whether a third window should be heard: two windows name the same
    language outside Parakeet's and one is sure of it, but the other is not
    sure enough for `verdict`.

    The third window, centred on the seam of the first two, must name the
    language at MIN_AGREEMENT or more. Measured on the same FLEURS clips
    (25 supported locales, 40 clips each, clean and in 5 dB babble, two
    window starts: 3656 sessions): 0 false flags with or without it, and 4
    more of 146 Korean, 12 more of 155 Japanese, 6 more of 144 Hindi
    sessions flagged."""
    (a, pa), (b, pb) = first, second
    return (
        a == b
        and a not in PARAKEET_LANGUAGES
        and max(pa, pb) >= MIN_PROBABILITY
        and UNSURE_FLOOR <= min(pa, pb) < MIN_AGREEMENT
    )


_N_FFT = 400
_HOP = 160
_FRAMES = 3000
_WINDOW = np.hanning(_N_FFT + 1)[:-1].astype(np.float32)


def log_mel(
    window: NDArray[np.float32], filters: NDArray[np.float32], frames: int = _FRAMES
) -> NDArray[np.float32]:
    """Whisper's input: the log-mel spectrogram of ``frames`` x 10 ms, zero-padded."""
    audio = np.zeros(frames * _HOP, dtype=np.float32)
    audio[: min(len(window), len(audio))] = window[: len(audio)]
    padded = np.pad(audio, _N_FFT // 2, mode="reflect")
    starts = np.arange(frames) * _HOP
    frames = padded[starts[:, None] + np.arange(_N_FFT)] * _WINDOW
    power = np.abs(np.fft.rfft(frames, axis=1)) ** 2
    mel = np.log10(np.maximum(filters @ power.T, 1e-10))
    mel = np.maximum(mel, mel.max() - 8.0)
    scaled: NDArray[np.float32] = ((mel + 4.0) / 4.0).astype(np.float32)
    return scaled[None]


def whisper_detector(model_dir: str, threads: int = 1) -> Detect:
    """Whisper base's language detector from the directory
    ``dev/language-detector/export_whisper_lid_onnx.py`` writes."""
    import onnxruntime as ort

    root = Path(model_dir)
    options = ort.SessionOptions()
    options.intra_op_num_threads = threads
    options.inter_op_num_threads = 1
    options.add_session_config_entry("session.intra_op.allow_spinning", "0")
    encoder = ort.InferenceSession(str(root / "encoder.int8.onnx"), options)
    decoder = ort.InferenceSession(str(root / "decoder.int8.onnx"), options)
    codes: list[str] = json.loads((root / "languages.json").read_text(encoding="utf-8"))
    filters = np.load(root / "mel-filters.npy")
    frames = int(encoder.get_inputs()[0].shape[-1])

    def detect(window: NDArray[np.float32]) -> tuple[str, float]:
        encoded = encoder.run(None, {"mel": log_mel(window, filters, frames)})[0]
        logits = decoder.run(None, {"encoded": encoded})[0][0].astype(np.float64)
        probabilities = np.exp(logits - logits.max())
        probabilities /= probabilities.sum()
        best = int(probabilities.argmax())
        return codes[best], float(probabilities[best])

    return detect


def speech_onset(buffer: NDArray[np.int16]) -> int | None:
    """The sample where speech starts in ``buffer``, or None while there is
    not enough audio to say."""
    usable = len(buffer) // _FRAME * _FRAME
    if usable < _SUSTAIN * _FRAME:
        return None
    frames = buffer[:usable].reshape(-1, _FRAME) / 32768.0
    level = np.sqrt((frames**2).mean(1))
    loud = level > max(_LOUD_FRACTION * float(np.percentile(level, 90)), _FLOOR_RMS)
    run = np.convolve(loud, np.ones(_SUSTAIN, dtype=int), "valid")
    held = np.flatnonzero(run >= _SUSTAIN_LOUD)
    if not len(held):
        return None
    return (int(held[0]) + int(np.argmax(loud[held[0] :]))) * _FRAME


class GuardRest:
    """Which sessions of a server need the detector.

    Most speakers keep one language, and a bilingual one comes back to each.
    Per language setting: after ``CONFIRMED_AFTER`` sessions whose first window
    was inside Parakeet's languages, sessions skip the detector (it costs the
    decode of a batch push about 50 ms on a lab machine), except one in
    ``PROBE_EVERY``. Another setting keeps its own count and leaves this one's
    alone. A setting never confirmed, or not heard for ``CONFIRMATION_TTL_S``,
    listens every session, and so does one whose session was flagged or whose
    first window was outside Parakeet's languages."""

    def __init__(self, clock: Callable[[], float] = time.monotonic) -> None:
        self._clock = clock
        self.reset()

    def reset(self) -> None:
        self._seen: dict[str | None, _Confirmation] = {}

    def due(self, language: str | None) -> bool:
        """Whether a session starting now needs the detector."""
        now = self._clock()
        seen = self._seen.get(language)
        if seen is None or now - seen.last > CONFIRMATION_TTL_S:
            seen = self._seen[language] = _Confirmation()
        seen.last = now
        seen.auditing = False
        if seen.confirmed < CONFIRMED_AFTER:
            return True
        if seen.skipped < PROBE_EVERY - 1:
            seen.skipped += 1
            return False
        seen.skipped = 0
        seen.probing = True
        return True

    def probing(self, language: str | None) -> bool:
        """Whether the session ``due`` just offered is the periodic probe, which
        the detector hears whatever any cheaper signal says."""
        seen = self._seen.get(language)
        return seen is not None and seen.probing

    def cleared(self, language: str | None) -> None:
        """A ``language`` session the probe cleared of the detector. It is not
        a confirmation (only the detector confirms), but it counts toward the
        next audit."""
        self._seen.setdefault(language, _Confirmation()).cleared += 1

    def scored(self, language: str | None, cleared: bool) -> None:
        """The probe scored a ``language`` session: whether it would have
        cleared it of the detector."""
        self._seen.setdefault(language, _Confirmation()).clearing = cleared

    def clearing(self, language: str | None) -> bool:
        """Whether the last ``language`` session the probe scored was one it
        clears: only then is the detector held back from the next one."""
        seen = self._seen.get(language)
        return seen is not None and seen.clearing

    def audit_due(self, language: str | None) -> bool:
        """Whether the session starting now is the one in ``PROBE_EVERY`` the
        detector hears whatever the probe says, once ``PROBE_EVERY - 1``
        sessions of ``language`` have gone without it."""
        seen = self._seen.setdefault(language, _Confirmation())
        if seen.cleared < PROBE_EVERY - 1:
            return False
        seen.cleared = 0
        seen.auditing = True
        return True

    def refund(self, language: str | None) -> None:
        """A session that was offered the probe, or an audit, carried no audio:
        it is still owed."""
        seen = self._seen.get(language)
        if seen is None:
            return
        if seen.probing:
            seen.probing = False
            seen.skipped = PROBE_EVERY - 1
        if seen.auditing:
            seen.auditing = False
            seen.cleared = PROBE_EVERY - 1

    def heard(self, language: str | None, inside: bool) -> None:
        """What a ``language`` session's first window was: inside Parakeet's languages or not."""
        seen = self._seen.setdefault(language, _Confirmation())
        seen.probing = False
        seen.cleared = 0
        if inside:
            seen.confirmed += 1
        else:
            seen.confirmed = 0
            seen.skipped = 0


class _Confirmation:
    """One language setting's run of sessions heard inside Parakeet's languages."""

    def __init__(self) -> None:
        self.confirmed = 0
        self.skipped = 0
        self.cleared = 0
        self.clearing = False
        self.auditing = False
        self.probing = False
        self.last = 0.0


class LanguageGuard:
    """One session's listener: feed it the audio, read ``language`` later."""

    def __init__(
        self,
        detect: Detect,
        *,
        burst_detect: Detect | None = None,
        silent: bool = False,
        deferred: bool = False,
        probe: LanguageProbe | None = None,
        audit: bool = False,
        on_cleared: Callable[[], None] | None = None,
        on_scored: Callable[[bool], None] | None = None,
        on_flag: Callable[[str], Awaitable[None]] | None = None,
        on_heard: Callable[[bool], None] | None = None,
    ) -> None:
        """``silent``: the session shows no text for the flagged speech (a
        dictation, where text lands in someone's field); ``on_flag`` hears the
        language once, as soon as it is known. ``detect`` is slow and light on
        the CPU, for speech that arrives as it is spoken, where a thread per
        core would only wake the decode's; ``burst_detect`` is quick and
        wide, for audio that arrives ahead of the clock (a long press
        buffered) and a decode that waits. ``deferred``: a session the rest
        rule skips keeps its first windows and listens only when
        ``review`` finds the decode's confidence below
        ``UNSURE_BELOW``, or, given a ``probe``, the encoder's frames score at
        or above its ``g`` (see ``review``)."""
        self._detect = detect
        self._probe = probe
        self._audit = audit
        self._on_cleared = on_cleared
        self._on_scored = on_scored
        self._inside: bool | None = None
        self._deferred = deferred
        self._held: list[bytes] = []
        self._held_samples = 0
        self._burst_detect = burst_detect
        self._first_fed: float | None = None
        self._fed = 0
        self.silent = silent
        self._on_flag = on_flag
        self._on_heard = on_heard
        self._buffer = np.zeros(0, dtype=np.int16)
        self._speech_from: int | None = None
        self._started = False
        self._task: asyncio.Task[None] | None = None
        self.language: str | None = None

    @property
    def deferred(self) -> bool:
        return self._deferred

    @property
    def wants_frames(self) -> bool:
        """Whether the decode's encoder frames are scored: by a session the probe
        may clear, or by an audit that logs whether it agreed with the detector."""
        return self._probe is not None and (self._deferred or self._audit)

    @property
    def marker(self) -> str:
        return f"[{language_name(self.language or '')} speech]"

    def feed(self, pcm: bytes) -> None:
        if self._deferred:
            if self._held_samples < HOLD_S * RATE:
                self._held.append(pcm)
                self._held_samples += len(pcm) // 2
            return
        if self._started:
            return
        if self._first_fed is None:
            self._first_fed = time.monotonic()
        self._fed += len(pcm) // 2
        self._buffer = np.concatenate(
            [self._buffer, np.frombuffer(pcm[: len(pcm) // 2 * 2], dtype="<i2")]
        )
        if self._speech_from is None:
            self._find_onset()
        if (
            self._speech_from is not None
            and len(self._buffer) - self._speech_from >= 2 * WINDOW_S * RATE
        ):
            self._started = True
            audio = self._buffer[self._speech_from :]
            self._buffer = np.zeros(0, dtype=np.int16)
            step = int(WINDOW_S * RATE)
            ahead = self._fed / RATE - (time.monotonic() - (self._first_fed or 0.0))
            detect = (
                self._burst_detect
                if self._burst_detect is not None and ahead > BURST_AHEAD_S
                else self._detect
            )
            windows = [audio[:step], audio[step : 2 * step], audio[step // 2 : step // 2 + step]]
            self._task = asyncio.ensure_future(self._decide(windows, detect))

    def _find_onset(self) -> None:
        onset = speech_onset(self._buffer)
        if onset is not None:
            self._speech_from = onset

    async def _decide(self, windows: list[NDArray[np.int16]], detect: Detect) -> None:
        def run() -> str | None:
            with zone("guard.detect"):
                heard = [detect(windows[0].astype(np.float32) / 32768.0)]
            # Two windows must name the same language outside Parakeet's: a
            # first one inside it settles the verdict, and the second costs
            # as much again.
            self._inside = heard[0][0] in PARAKEET_LANGUAGES
            if self._on_heard is not None:
                self._on_heard(self._inside)
            if heard[0][0] not in PARAKEET_LANGUAGES:
                with zone("guard.detect"):
                    heard.append(detect(windows[1].astype(np.float32) / 32768.0))
                flagged = verdict(heard[0], heard[1])
                if flagged is None and undecided(heard[0], heard[1]):
                    with zone("guard.detect"):
                        heard.append(detect(windows[2].astype(np.float32) / 32768.0))
                    flagged = verdict(max(heard[:2], key=lambda h: h[1]), heard[2])
            else:
                flagged = None
            log.info(
                "language guard heard %s (levels %s, from %.1f s): %s",
                heard,
                [round(float(np.sqrt(np.mean((w / 32768.0) ** 2))), 4) for w in windows],
                (self._speech_from or 0) / RATE,
                flagged or "ok",
            )
            return flagged

        try:
            self.language = await asyncio.to_thread(run)
            if self.language and self._on_flag is not None:
                await self._on_flag(self.language)
        except Exception:
            log.exception("language guard: the detector failed; the session goes on without it")

    async def review(
        self, confidence: float | None, frames: NDArray[np.float32] | None = None
    ) -> None:
        """What the kept session is owed once it is decoded, the cheapest
        evidence first. With a probe, ``frames`` (the decode's encoder output,
        [1024, T] from the start of the audio) score below its ``g``: the
        language is one Parakeet follows, unless the decode itself was unsure.
        Frames that score at or above ``g``, or that cannot be scored, send
        the session to the detector. Without a probe, or when the probe has
        cleared the session, ``confidence`` (the mean probability of the tokens
        the decode chose) below ``UNSURE_BELOW`` does the same: speech in a
        language Parakeet cannot follow decodes to low-probability garbage; a
        decode that chose no token has nothing to warn about."""
        if self._audit:
            await self._compare(frames)
            return
        if not self._held:
            return
        if self._probe is not None:
            score = self._score(frames)
            if score is None:
                await self.escalate("no probe score")
                return
            if self._on_scored is not None:
                self._on_scored(score < self._probe.g)
            if score >= self._probe.g:
                await self.escalate(f"probe score {score:.2f} >= {self._probe.g:.2f}")
                return
            log.info("language guard: gate passed (probe score %.2f < %.2f)", score, self._probe.g)
        if confidence is not None and confidence < UNSURE_BELOW:
            await self.escalate(f"decode confidence {confidence:.3f}")
        elif self._on_cleared is not None:
            self._on_cleared()

    async def _compare(self, frames: NDArray[np.float32] | None) -> None:
        """An audited session heard the detector whatever the probe says; say
        whether the two agreed."""
        language = await self.settled()
        if self._probe is None or self._inside is None:
            return
        score = self._score(frames, self._speech_from)
        if score is None:
            return
        cleared = score < self._probe.g
        if self._on_scored is not None:
            self._on_scored(cleared)
        log.info(
            "language guard: audit, the probe %s the session (score %.2f, g %.2f) and the "
            "detector %s it: %s",
            "cleared" if cleared else "did not clear",
            score,
            self._probe.g,
            "did not flag" if language is None else "flagged",
            "agree" if cleared == (language is None) else "DISAGREE",
        )

    def _score(self, frames: NDArray[np.float32] | None, onset: int | None = None) -> float | None:
        if frames is None or self._probe is None:
            return None
        if onset is None:
            onset = speech_onset(np.frombuffer(b"".join(self._held), dtype="<i2"))
        if onset is None:
            return None
        return self._probe.score(frames, onset / RATE)

    async def escalate(self, reason: str) -> None:
        """Listen now, to what the session kept."""
        log.info("language guard: listening to the held session (%s)", reason)
        held, self._held, self._deferred = self._held, [], False
        for pcm in held:
            self.feed(pcm)
        await self.settled()

    async def settled(self) -> str | None:
        """The verdict, once the detector has had its say."""
        if self._task is not None:
            await self._task
        return self.language

    async def watch(
        self, audio: AsyncIterator[PcmChunk], *, settle: bool = True
    ) -> AsyncIterator[PcmChunk]:
        """``audio`` as it comes. By default the stream ends only once the
        verdict is in, so a streaming session's last decode cannot race it; a
        session that decodes once, then asks ``settled``, passes ``settle=False``
        and works while the detector does."""
        async for chunk in audio:
            self.feed(chunk.data)
            yield chunk
        if settle:
            await self.settled()
