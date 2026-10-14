"""Stand-ins for the NPU engine and Whisper's tokenizer, so the decode loop,
the adapter and the probe run without hardware or the tokenizers package."""

from __future__ import annotations

import re

import numpy as np

from myna.testbed.amd_npu.decode import (
    END_LANGUAGES,
    EOT,
    FIRST_LANGUAGE,
    NO_SPEECH,
    NO_TIMESTAMPS,
    SOT,
    Tokenizer,
)

PADDED_VOCAB = 51872
LANGUAGES = ("en", "zh", "de", "es", "ru", "ko", "fr", "ja")


class _Encoding:
    def __init__(self, ids: list[int]) -> None:
        self.ids = ids


class FakeHfTokenizer:
    """Whisper's byte-level BPE reduced to one id per whitespace-led word: ids
    from 1000 up in first-seen order, so any text round-trips."""

    def __init__(self) -> None:
        self._ids: dict[str, int] = {}
        self._pieces: dict[int, str] = {}

    def _id(self, piece: str) -> int:
        if piece not in self._ids:
            self._ids[piece] = 1000 + len(self._ids)
            self._pieces[self._ids[piece]] = piece
        return self._ids[piece]

    def encode(self, text: str, add_special_tokens: bool = False) -> _Encoding:
        assert add_special_tokens is False
        return _Encoding([self._id(p) for p in re.findall(r"\s*\S+", text)])

    def decode(self, ids: list[int], skip_special_tokens: bool = False) -> str:
        return "".join(self._pieces[i] for i in ids)

    def token_to_id(self, token: str) -> int | None:
        code = token[2:-2]
        return FIRST_LANGUAGE + LANGUAGES.index(code) if code in LANGUAGES else None

    def id_to_token(self, token: int) -> str:
        return f"<|{LANGUAGES[token - FIRST_LANGUAGE]}|>"


def tokenizer() -> Tokenizer:
    return Tokenizer(FakeHfTokenizer())


class FakeEngine:
    """The NPU engine's step API answering from a script.

    After ``<|startoftranscript|>`` it favours ``language`` and gives
    ``<|nospeech|>`` the logit ``no_speech``; after ``<|notimestamps|>`` it
    says ``text`` one token per step with probability ``confidence``, then
    end of text. ``favour`` adds logits wherever the caller wants to tempt
    the decoder (special tokens, symbols); ``favour_first`` only where the
    first text token is chosen."""

    def __init__(
        self,
        text: list[int],
        *,
        language: int = FIRST_LANGUAGE,
        no_speech: float = -10.0,
        confidence: float = 0.99,
        endless: bool = False,
        favour: dict[int, float] | None = None,
        favour_first: dict[int, float] | None = None,
        fail_on: str | None = None,
    ) -> None:
        self.text = text
        self.language = language
        self.no_speech = no_speech
        self.confidence = confidence
        self.endless = endless
        self.favour = favour or {}
        self.favour_first = favour_first or {}
        self.fail_on = fail_on
        self.encoded: list[np.ndarray] = []
        self.fed: list[list[int]] = []
        self.closed = 0
        self.flm_version = "v-test"

    def _fail(self, call: str) -> None:
        if self.fail_on == call:
            from myna.testbed.amd_npu.engine import NpuError

            raise NpuError(f"{call} failed")

    def encode(self, mel: np.ndarray) -> None:
        self._fail("encode")
        assert mel.shape == (128, 3000) and mel.dtype == np.uint16
        self.encoded.append(mel)
        self.fed.append([])

    def reset(self) -> None:
        self.fed.append([])

    def _peaked(self, token: int) -> np.ndarray:
        logits = np.zeros(PADDED_VOCAB, np.float32)
        # p(token) = confidence against a flat rest of the real vocabulary.
        rest = (1 - self.confidence) / (51866 - 1)
        logits[token] = np.log(self.confidence / rest)
        return logits

    def step(self, token: int) -> np.ndarray:
        self._fail("step")
        sequence = self.fed[-1]
        sequence.append(token)
        if token == SOT:
            logits = np.zeros(PADDED_VOCAB, np.float32)
            logits[FIRST_LANGUAGE:END_LANGUAGES] = 1.0
            logits[self.language] = 20.0
            logits[NO_SPEECH] = self.no_speech
        else:
            start = sequence.index(NO_TIMESTAMPS) + 1 if NO_TIMESTAMPS in sequence else None
            if start is None:
                logits = np.zeros(PADDED_VOCAB, np.float32)
            else:
                said = len(sequence) - start
                if self.endless:
                    nxt = self.text[said % len(self.text)]
                else:
                    nxt = self.text[said] if said < len(self.text) else EOT
                logits = self._peaked(nxt)
        for favoured, bonus in self.favour.items():
            logits[favoured] += bonus
        if token == NO_TIMESTAMPS:
            for favoured, bonus in self.favour_first.items():
                logits[favoured] += bonus
        return logits

    def close(self) -> None:
        self.closed += 1
