"""Did the decoder transcribe the speech it was given?

Both CPU decoders in the testbed drop stretches of speech on particular inputs
- the Parakeet int8 encoder goes blank over part of a window (parakeet.py,
`_COLLAPSE_WORDS_PER_SECOND`), faster-whisper skips a sentence in a long region
- and both recover when the same audio is decoded again with its edges nudged.
Neither failure is visible in the text: the transcript reads cleanly, it is
just missing a sentence. What *is* visible is the audio the decode left
uncovered, which is what this module measures.

Measured 2026-09-17/18 over the 302 s long-form and 261 s no-gaps stress clips:
8.5% of 153 Parakeet regions and 1 of 5 whisper-base regions of the stress clip
left >= 2 s of loud audio with no token in it, against 1.5 s worst case on the
healthy ones. A pause never registers, however long, because loud is measured
against the region's own speech.

That only says anything about a region that *has* speech, so `has_speech`
guards it: a region of nothing but room tone is loud relative to itself at any
level, and would otherwise spend the whole ladder looking for words nobody
said - the shipped hold-to-talk window before the user starts speaking.

The nudge is a lottery per window, so callers try `RETRY_PADS` in order and
keep whichever decode leaves the least speech untranscribed.
"""

from __future__ import annotations

import numpy as np
from numpy.typing import NDArray

from myna.core import TranscriptionError, TranscriptionProgress
from myna.testbed.streaming.highpass import HighPass

SPEECH_NOT_TRANSCRIBED = "speech_not_transcribed"

# A stretch of loud audio with no token in it is never legitimate; 2 s is well
# clear of the pauses and timestamp coarseness of a healthy decode.
UNTRANSCRIBED_GAP_S = 2.0
RETRY_PADS = (0.2, 0.3)
# Loud audio, in all, that no token covers before a stretch counts as lost
# speech when tokens are timed at their onsets (parakeet): the first 3.4 s of a
# window went missing with 1.9 s of it loud.
LOUD_GAP_S = 1.0

_RATE = 16_000
_FRAME = 480  # 30 ms, the VAD's frame
# Loud relative to the region's own speech.
_LOUD_RATIO = 0.25
# Speech is modulated and room tone is not, so a region counts as speech only
# when its loud tenth stands clear of its own quiet tenth. Measured p90/p10:
# 1.09 for noise at any level, 4.9 for the worst clip of the balanced corpus
# and 5.6 for the worst region of the deliberately gapless stress clip. The
# absolute minimum only rules out digital silence and 16-bit rounding noise
# (about 3e-5): it sits at -70 dBFS, below speech from a very quiet microphone
# (a -66 dBFS clip has a loud tenth near 1e-3). At 0.004 (-48 dBFS) Whisper's
# streaming path heard nothing in speech 18 dB lower than that and returned
# empty text with no error.
_SPEECH_OVER_FLOOR = 3.0
_SPEECH_FLOOR = 0.0003


def _frame_rms(samples: NDArray[np.float32]) -> NDArray[np.float32] | None:
    frames = len(samples) // _FRAME
    if not frames:
        return None
    block = HighPass()(samples[: frames * _FRAME]).reshape(-1, _FRAME)
    return np.sqrt(np.mean(block * block, axis=1))


def _speech_level(rms: NDArray[np.float32]) -> float:
    """The level the region's speech sits at, or 0.0 when it holds none."""
    peak = float(np.percentile(rms, 90))
    floor = float(np.percentile(rms, 10))
    if peak < max(floor * _SPEECH_OVER_FLOOR, _SPEECH_FLOOR):
        return 0.0
    return peak


def has_speech(samples: NDArray[np.float32]) -> bool:
    """Is there anything in ``samples`` a decode could have transcribed?

    Callers use this to decide whether a decode that produced little or
    nothing is worth retrying at all. Room tone is not, however loud."""
    rms = _frame_rms(samples)
    return rms is not None and _speech_level(rms) > 0.0


def untranscribed_gap(
    samples: NDArray[np.float32],
    spans: list[tuple[float, float]],
    loud_s: float = UNTRANSCRIBED_GAP_S,
) -> float:
    """The longest stretch of loud audio in ``samples`` that no token covers.

    ``spans`` are the (start, end) seconds each token or word accounts for,
    from the start of ``samples`` and in order. A caller passes the times it
    can trust: a token timed only at its onset accounts for (t, t), and so
    does an aligned whisper word, whose *end* stretches across a stretch the
    decode skipped and would hide it. A segment-level time, where one span
    stands for the words inside it, accounts for the whole span.

    ``loud_s`` is how much loud audio a stretch holds before it counts as
    speech skipped, when its median alone does not say so.

    A region with no speech in it has no gap, whatever its level."""
    rms = _frame_rms(samples)
    if rms is None:
        return 0.0
    frames = len(rms)
    speech = _speech_level(rms)
    if not speech:
        return 0.0
    loud = speech * _LOUD_RATIO
    total = len(samples) / _RATE
    worst = 0.0
    covered = 0.0
    for start, end in [*spans, (total, total)]:
        if start - covered > worst:
            lo = min(max(int(covered * _RATE) // _FRAME, 0), frames - 1)
            hi = max(lo + 1, min(int(start * _RATE) // _FRAME, frames))
            stretch = rms[lo:hi]
            # The median alone misses a long skip over speech with pauses in
            # it: 26 s of read sentences sat just under the line (whisper,
            # 2026-10-13). Two seconds of loud audio in all is words too.
            loud_for = np.count_nonzero(stretch > loud) * _FRAME / _RATE
            if float(np.median(stretch)) > loud or loud_for >= loud_s:
                worst = start - covered
        covered = max(covered, end)
    return worst


def speech_partly_lost(lost: list[float]) -> TranscriptionProgress:
    """The warning for a session whose ladder left ``lost`` seconds of speech
    untranscribed."""
    return TranscriptionProgress(
        warning=f"About {sum(lost):.0f} s of the speech could not be transcribed."
    )


def speech_lost_error() -> TranscriptionError:
    return TranscriptionError(
        code=SPEECH_NOT_TRANSCRIBED,
        message="The speech could not be transcribed. Please try again.",
    )
