"""Greedy Whisper decoding over an engine that runs one decoder step per call.

The NPU engine (``engine.NpuEngine``) exposes Whisper as ``encode`` a 30 s
window, ``step`` one token to the next position's logits, and ``reset`` the
decoder while keeping the encoder output. Everything else is here, and is
standard Whisper rather than FastFlowLM's server loop, whose forced timestamp
after every 16 text tokens truncated sentences (8.0% English WER against
3.0% for this loop on the same NPU and weights):

    [<|startofprev|> prompt...] <|startoftranscript|> <|lang|> <|transcribe|>
    <|notimestamps|> text... <|endoftext|>

with OpenAI's non-speech suppression, every special token suppressed in the
text, a blank or end-of-text suppressed as the first token, and the 448-token
context covering prompt and text. There is no batched prefill: each prompt
token costs one NPU step (17.4 ms measured), which is why prompts are capped
by the caller.

Temperature fallback, the no-speech gate and their thresholds follow the
faster-whisper adapter's shipped policy.
"""

from __future__ import annotations

import math
import zlib
from collections.abc import Sequence
from dataclasses import dataclass
from typing import Any, Protocol

import numpy as np
from numpy.typing import NDArray

EOT = 50257
SOT = 50258
FIRST_LANGUAGE = 50259
END_LANGUAGES = 50359  # exclusive: <|en|> .. <|yue|>
TRANSCRIBE = 50360
SOT_PREV = 50362
NO_SPEECH = 50363
NO_TIMESTAMPS = 50364
VOCAB = 51866  # the engine pads its logits to a multiple of 32
BLANK = 220  # " "
MAX_CONTEXT = 448

COMPRESSION_RATIO_THRESHOLD = 2.4
NO_SPEECH_THRESHOLD = 0.6

# openai/whisper's tokenizer.non_speech_tokens: symbols and music notes a
# transcript never needs, suppressed with and without a leading space.
_NON_SPEECH_SYMBOLS = [
    *list('"#()*+/:;<=>@[\\]^_`{|}~「」『』'),
    "<<",
    ">>",
    "<<<",
    ">>>",
    "--",
    "---",
    "-(",
    "-[",
    "('",
    '("',
    "((",
    "))",
    "(((",
    ")))",
    "[[",
    "]]",
    "{{",
    "}}",
    "♪♪",
    "♪♪♪",
]
_MUSIC = "♩♪♫♬♭♮♯"


class Engine(Protocol):
    def encode(self, mel: NDArray[np.uint16]) -> None: ...

    def step(self, token: int) -> NDArray[np.float32]: ...

    def reset(self) -> None: ...


class Tokenizer:
    """Whisper's byte-level BPE, from the model's tokenizer.json."""

    def __init__(self, hf_tokenizer: Any) -> None:
        self._tok = hf_tokenizer

    @classmethod
    def from_file(cls, path: str) -> Tokenizer:
        from tokenizers import Tokenizer as HfTokenizer

        return cls(HfTokenizer.from_file(path))

    def encode(self, text: str) -> list[int]:
        ids: list[int] = self._tok.encode(text, add_special_tokens=False).ids
        return ids

    def decode(self, ids: Sequence[int]) -> str:
        text: str = self._tok.decode([i for i in ids if i < EOT])
        return text

    def language_token(self, code: str) -> int | None:
        token = self._tok.token_to_id(f"<|{code}|>")
        if token is None or not FIRST_LANGUAGE <= token < END_LANGUAGES:
            return None
        return int(token)

    def language_code(self, token: int) -> str:
        name: str = self._tok.id_to_token(token)
        return name[2:-2]

    def non_speech(self) -> list[int]:
        out = {self.encode(" -")[0], self.encode(" '")[0]}
        for symbol in [*_NON_SPEECH_SYMBOLS, *_MUSIC]:
            for ids in (self.encode(symbol), self.encode(" " + symbol)):
                if len(ids) == 1 or symbol in _MUSIC:
                    out.add(ids[0])
        return sorted(out)


@dataclass(frozen=True)
class Window:
    """What one 30 s window decoded to. ``tokens`` exclude the end of text;
    ``probabilities`` are the decoder's for each, before temperature;
    ``silent`` is faster-whisper's no-speech skip, which drops them."""

    tokens: tuple[int, ...]
    probabilities: tuple[float, ...]
    language: int
    no_speech_prob: float
    avg_logprob: float
    compression_ratio: float
    temperature: float
    silent: bool


def _log_softmax(logits: NDArray[np.float32]) -> NDArray[np.float64]:
    x = logits.astype(np.float64)
    peak = x.max()
    out: NDArray[np.float64] = x - peak - math.log(np.exp(x - peak).sum())
    return out


def compression_ratio(text: str) -> float:
    data = text.encode()
    return len(data) / len(zlib.compress(data))


class Decoder:
    """Greedy decode of one window, with faster-whisper's fallback ladder."""

    def __init__(
        self,
        tokenizer: Tokenizer,
        *,
        temperatures: Sequence[float],
        log_prob_threshold: float,
    ) -> None:
        self.tokenizer = tokenizer
        suppress = np.zeros(VOCAB, bool)
        suppress[tokenizer.non_speech()] = True
        suppress[EOT + 1 :] = True  # every special token and timestamp
        self._suppress = suppress
        self._temperatures = tuple(temperatures)
        self._log_prob_threshold = log_prob_threshold
        # Seeded: a session decodes the same way every time.
        self._rng = np.random.default_rng(0)

    def detect_language(self, engine: Engine) -> int:
        """The most likely language token for the encoded window."""
        engine.reset()
        logits = engine.step(SOT)
        return FIRST_LANGUAGE + int(np.argmax(logits[FIRST_LANGUAGE:END_LANGUAGES]))

    def decode(
        self,
        engine: Engine,
        mel: NDArray[np.uint16],
        *,
        language: int | None,
        prompt: Sequence[int] = (),
    ) -> Window:
        """Encode ``mel`` and decode it. ``language`` None detects it;
        ``prompt`` is previous text, fed after ``<|startofprev|>``."""
        engine.encode(mel)
        if language is None:
            language = self.detect_language(engine)
        prefix = [*([SOT_PREV, *prompt] if prompt else []), SOT, language, TRANSCRIBE]
        prefix.append(NO_TIMESTAMPS)
        attempts: list[Window] = []
        for temperature in self._temperatures:
            window = self._run(engine, prefix, language, temperature)
            if window.silent or self._acceptable(window):
                return window
            attempts.append(window)
        # Every temperature failed: faster-whisper keeps the likeliest result,
        # preferring one that is not a repetition loop.
        unlooped = [w for w in attempts if w.compression_ratio <= COMPRESSION_RATIO_THRESHOLD]
        return max(unlooped or attempts, key=lambda w: w.avg_logprob)

    def score(self, engine: Engine, language: int, texts: Sequence[Sequence[int]]) -> list[float]:
        """The decoder's log-likelihood of each of ``texts`` over the window
        ``engine`` encoded last, teacher-forced after the decode's own
        prefix without previous text. One NPU step per token, every text
        whole: borrowing the first text's ending for a later one let doubled
        words through ("a stewpan pan") on the keyword tier."""
        out = []
        for text in texts:
            engine.reset()
            for token in (SOT, language, TRANSCRIBE):
                engine.step(token)
            logits = engine.step(NO_TIMESTAMPS)
            total = 0.0
            for i, token in enumerate(text):
                total += float(_log_softmax(logits[:VOCAB])[token])
                if i + 1 < len(text):
                    logits = engine.step(token)
            out.append(total)
        return out

    def _acceptable(self, window: Window) -> bool:
        return (
            window.compression_ratio <= COMPRESSION_RATIO_THRESHOLD
            and window.avg_logprob >= self._log_prob_threshold
        )

    def _run(self, engine: Engine, prefix: list[int], language: int, temperature: float) -> Window:
        engine.reset()
        sot = prefix.index(SOT)
        for token in prefix[: sot + 1]:
            logits = engine.step(token)
        no_speech_prob = float(np.exp(_log_softmax(logits[:VOCAB])[NO_SPEECH]))
        for token in prefix[sot + 1 :]:
            logits = engine.step(token)
        tokens: list[int] = []
        probabilities: list[float] = []
        total_logprob = 0.0
        for _ in range(MAX_CONTEXT - len(prefix)):
            scores = logits[:VOCAB].astype(np.float32)
            scores[self._suppress] = -np.inf
            if not tokens:
                scores[[BLANK, EOT]] = -np.inf
            logprobs = _log_softmax(scores)
            if temperature == 0:
                token = int(np.argmax(scores))
            else:
                weights = np.exp(logprobs / temperature)
                token = int(self._rng.choice(VOCAB, p=weights / weights.sum()))
            total_logprob += float(logprobs[token])
            if token == EOT:
                break
            tokens.append(token)
            probabilities.append(math.exp(float(logprobs[token])))
            logits = engine.step(token)
        avg_logprob = total_logprob / (len(tokens) + 1)
        return Window(
            tokens=tuple(tokens),
            probabilities=tuple(probabilities),
            language=language,
            no_speech_prob=no_speech_prob,
            avg_logprob=avg_logprob,
            compression_ratio=compression_ratio(self.tokenizer.decode(tokens)),
            temperature=temperature,
            silent=no_speech_prob > NO_SPEECH_THRESHOLD and avg_logprob < self._log_prob_threshold,
        )
