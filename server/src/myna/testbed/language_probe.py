"""A cheap first read on the language of a session, from Parakeet's own encoder.

Whisper is the language guard's detector, and a session in a language Parakeet
follows (nearly all of them) pays for it to learn nothing. The probe is a
linear read of the frames Parakeet's encoder already computed for the session,
trained to be sure of one thing only: that a session is *not* in a language
Whisper would flag. A session scoring below the file's ``g`` goes without
Whisper; every other session, and every one the probe cannot score, gets the
detector as before. ``dev/language-detector/train_language_probe.py`` trains it
and picks ``g`` as the lowest score of any session Whisper catches, scored by
a model that never saw that session's language.

The file is bound to the encoder it was trained on: another model's frames
mean something else, so a file for a different encoder is not used.
"""

from __future__ import annotations

import json
import logging
from pathlib import Path

import numpy as np
from numpy.typing import NDArray

log = logging.getLogger(__name__)

FILE = "language-probe.json"
VERSION = 1
# Encoder frames last 80 ms; the probe reads 7 s of them from the speech onset.
FRAME_S = 0.08
FRAMES = 88
FEATURES = 1024


class LanguageProbe:
    def __init__(
        self,
        *,
        g: float,
        bias: float,
        mean: NDArray[np.float64],
        scale: NDArray[np.float64],
        weights: NDArray[np.float64],
        encoder: str,
    ) -> None:
        self.g = g
        self.encoder = encoder
        self._bias = bias
        self._mean = mean
        self._scale = scale
        self._weights = weights

    @classmethod
    def load(cls, directory: str | Path, encoder: str) -> LanguageProbe | None:
        """The probe next to the detector in ``directory``, or None when there
        is none, it is not for ``encoder``, or it is not a probe we read."""
        path = Path(directory) / FILE
        if not path.is_file():
            return None
        try:
            raw = json.loads(path.read_text(encoding="utf-8"))
            if raw["version"] != VERSION or raw["frames"] != FRAMES:
                raise ValueError(f"version {raw['version']}, {raw['frames']} frames")
            probe = cls(
                g=float(raw["g"]),
                bias=float(raw["bias"]),
                mean=np.asarray(raw["mean"], dtype=np.float64),
                scale=np.asarray(raw["scale"], dtype=np.float64),
                weights=np.asarray(raw["weights"], dtype=np.float64),
                encoder=str(raw["encoder"]),
            )
            if (
                not probe._weights.shape
                == probe._mean.shape
                == probe._scale.shape
                == (2 * FEATURES,)
            ):
                raise ValueError("wrong shape")
        except (OSError, KeyError, ValueError, TypeError):
            log.exception("language probe unreadable; every session keeps the detector")
            return None
        if probe.encoder != encoder:
            log.warning(
                "language probe is for %s, not %s; every session keeps the detector",
                probe.encoder,
                encoder,
            )
            return None
        return probe

    def score(self, frames: NDArray[np.float32], onset_s: float) -> float | None:
        """The probe's score for ``frames`` ([1024, T] encoder output of audio
        from its start) with speech starting at ``onset_s``, or None when
        there are too few frames after the onset to read."""
        start = int(onset_s / FRAME_S)
        window = frames[:, start : start + FRAMES]
        if frames.shape[0] != FEATURES or window.shape[1] < FRAMES // 2:
            return None
        pooled = np.concatenate([window.mean(1), window.std(1)]).astype(np.float64)
        return float(((pooled - self._mean) / self._scale) @ self._weights + self._bias)

    def clears(self, frames: NDArray[np.float32], onset_s: float) -> float | None:
        """The score when it is below ``g`` (the session is not one Whisper
        would flag), else None."""
        score = self.score(frames, onset_s)
        return score if score is not None and score < self.g else None
