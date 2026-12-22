"""Whisper large-v3-turbo on an AMD XDNA2 NPU, in this process.

FastFlowLM's ``libwhisper_npu`` (built from its flm-dev-kit) runs the
encoder and the decoder step; our shim (server/native/amd_npu_whisper) gives it a C API; the log-mel
front end, tokenizer and greedy decode loop are here (``frontend``,
``decode``). Batch only: each region of ``run_deferred_batch`` fits one 30 s
window (``ONE_WINDOW``), so FastFlowLM's long-form chunker never runs.

Silence is stripped with faster-whisper's Silero VAD before a region is
encoded, as the CPU engine does for these weights: without it the decoder
writes "you" into silence, and its no-speech probability stays near zero
there, so the no-speech gate cannot catch it. A region with no speech costs
no NPU time at all.

The previous-text prompt carries the session prompt and the text committed
so far. Each prompt token is one NPU decoder step (17.4 ms) because the
engine has no batched prefill, so the prompt is capped far below the CPU
engine's: ``PROMPT_TOKENS`` in all.

The NPU passes ``myna.server.npu_probe``'s checks before it serves: AMD's
device boundary, then the known-answer clip on the first engine loaded. The
server runs this at start (``verify``) and closes that engine once it passes,
so the NPU holds no model until someone dictates. A refusal holds for
the process: every session fails with its reason, and the server stays up
rather than restart into the same refusal. An NPU error during the check is
no verdict, and the next load checks again.

``unload`` destroys the engine: its model and NPU buffers go, though about
64 MiB of driver memory stays with libhrx until the process exits.
"""

from __future__ import annotations

import asyncio
import contextlib
import logging
import os
import threading
from collections.abc import AsyncIterator, Callable
from pathlib import Path
from typing import TYPE_CHECKING, Any, NoReturn

from myna.core import (
    PHASE_PREPARING,
    PHASE_READY,
    Capabilities,
    EventSink,
    PcmChunk,
    Segment,
    SessionConfig,
    TranscriptionDone,
    TranscriptionError,
    TranscriptionFinal,
    TranscriptionProgress,
)
from myna.core.language import LanguageReport
from myna.server import npu_probe
from myna.testbed.adapter import Candidate, runtime_versions
from myna.testbed.amd_npu.decode import Decoder, Tokenizer, Window
from myna.testbed.amd_npu.engine import NpuEngine, NpuError
from myna.testbed.amd_npu.frontend import log_mel
from myna.testbed.keyword_bias import (
    KeywordCorrector,
    keyword_corrector,
    prompt_with_keywords,
    scored_near_misses,
)
from myna.testbed.streaming.strategies import Hypothesis, Word
from myna.testbed.whisper import (
    _LOG_PROB_THRESHOLD,
    _TEMPERATURE_LADDER,
    _UNALIGNED_WORD,
    WHISPER_RATE,
    _iso639_1,
)

if TYPE_CHECKING:
    import numpy as np
    from numpy.typing import NDArray

_log = logging.getLogger(__name__)

# 64 prompt steps cost 1.1 s on top of a ~2.4 s window. The CPU engine's
# 223 would add 3.9 s.
PROMPT_TOKENS = 64

_LOAD_HEARTBEAT_SECONDS = 2.0

SpeechFilter = Callable[["NDArray[np.float32]"], "NDArray[np.float32]"]
DeviceCheck = Callable[[], tuple[str | None, str | None]]
KnownAnswer = Callable[[Any, Tokenizer], str | None]


class NpuUnusable(Exception):
    """The NPU failed the probe's checks; the message says why."""


def _device_verdict() -> tuple[str | None, str | None]:
    return npu_probe.device_verdict()


def _known_answer(engine: Any, tokenizer: Tokenizer) -> str | None:
    return npu_probe.known_answer_wrong_because(engine, tokenizer)


def _silero_speech(samples: NDArray[np.float32]) -> NDArray[np.float32]:
    """``samples`` with faster-whisper's default VAD's non-speech removed."""
    import numpy as np
    from faster_whisper.vad import VadOptions, collect_chunks, get_speech_timestamps

    chunks = get_speech_timestamps(samples, VadOptions())
    if not chunks:
        return samples[:0]
    pieces, _ = collect_chunks(samples, chunks)
    speech: NDArray[np.float32] = np.concatenate(pieces)
    return speech


class _Model:
    def __init__(self, engine: Any, tokenizer: Tokenizer) -> None:
        self.engine = engine
        self.tokenizer = tokenizer
        self.decoder = Decoder(
            tokenizer, temperatures=_TEMPERATURE_LADDER, log_prob_threshold=_LOG_PROB_THRESHOLD
        )
        # One NPU context per process: sessions take turns.
        self.lock = threading.Lock()


class AmdNpuWhisperAdapter:
    def __init__(
        self,
        model_dir: str,
        runtime_dir: str,
        *,
        engine_factory: Callable[[Path, Path], Any] = NpuEngine,
        tokenizer_factory: Callable[[str], Tokenizer] = Tokenizer.from_file,
        speech_filter: SpeechFilter = _silero_speech,
        device_check: DeviceCheck = _device_verdict,
        known_answer: KnownAnswer = _known_answer,
    ) -> None:
        self._model_dir = Path(model_dir)
        self._runtime_dir = Path(runtime_dir)
        self._engine_factory = engine_factory
        self._tokenizer_factory = tokenizer_factory
        self._speech_filter = speech_filter
        self._device_check = device_check
        self._known_answer = known_answer
        self._verified = False
        self._unusable: str | None = None
        self._model: _Model | None = None
        self._model_lock = asyncio.Lock()
        self._flm_version: str | None = None

    @property
    def streaming(self) -> bool:
        return False

    @property
    def _label(self) -> str:
        return os.path.basename(str(self._model_dir).rstrip("/")) or str(self._model_dir)

    @property
    def candidate(self) -> Candidate:
        return Candidate(
            model=f"whisper-{self._label}",
            engine="amd-npu",
            streaming_strategy="commit-on-finalize",
        )

    def capabilities(self) -> Capabilities:
        runtime = {**runtime_versions(("tokenizers", "tokenizers")), "device": "npu"}
        if self._flm_version is not None:
            runtime["fastflowlm"] = self._flm_version
        # Defaults: any language, 16 kHz mono S16LE, no translation.
        return Capabilities(
            models=(f"whisper-{self._label}",),
            punctuation=True,
            keywords=True,
            streaming=False,
            timestamps=True,
            runtime=runtime,
        )

    async def _load_model(self) -> _Model:
        async with self._model_lock:
            if self._model is None:
                self._model = await asyncio.to_thread(self._build)
                self._flm_version = self._model.engine.flm_version
        return self._model

    def _build(self) -> _Model:
        if self._unusable is not None:
            raise NpuUnusable(self._unusable)
        firmware = None
        if not self._verified:
            reason, firmware = self._device_check()
            if reason is not None:
                self._refuse(reason, firmware)
        tokenizer = self._tokenizer_factory(str(self._model_dir / "tokenizer.json"))
        engine = self._engine_factory(self._runtime_dir, self._model_dir)
        if not self._verified:
            try:
                wrong = self._known_answer(engine, tokenizer)
            except BaseException:
                with contextlib.suppress(Exception):
                    engine.close()
                raise
            if wrong is not None:
                with contextlib.suppress(Exception):
                    engine.close()
                self._refuse(wrong, firmware)
            self._verified = True
        return _Model(engine, tokenizer)

    def _refuse(self, reason: str, firmware: str | None) -> NoReturn:
        self._unusable = npu_probe.unusable_message(reason, firmware)
        raise NpuUnusable(self._unusable)

    async def verify(self) -> None:
        """Check the NPU, then close the engine the check loaded: the first
        session loads its own. The server calls this at start. Logs a failure
        rather than raising it."""
        try:
            async with self._model_lock:
                if not self._verified:
                    model = await asyncio.to_thread(self._build)
                    self._flm_version = model.engine.flm_version
                    with contextlib.suppress(Exception):
                        await asyncio.to_thread(self._close, model)
        except NpuUnusable as exc:
            _log.error("%s", exc)
        except Exception:
            _log.exception("the NPU engine failed to load; the next session tries again")
        else:
            _log.info("the AMD NPU passed its checks")

    async def unload(self) -> None:
        """Destroy the engine (idle unload); the next session loads it again.
        Idempotent."""
        async with self._model_lock:
            model, self._model = self._model, None
        if model is not None:
            await asyncio.to_thread(self._close, model)

    @staticmethod
    def _close(model: _Model) -> None:
        with model.lock:
            model.engine.close()

    async def _drop(self, model: _Model) -> None:
        """Forget an engine that failed mid-decode, so the next session starts
        from a fresh one rather than from whatever state the NPU left."""
        async with self._model_lock:
            if self._model is model:
                self._model = None
        with contextlib.suppress(Exception):
            await asyncio.to_thread(self._close, model)

    async def _load_with_heartbeat(self, emit: EventSink) -> _Model:
        load = asyncio.ensure_future(self._load_model())
        await emit(TranscriptionProgress(phase=PHASE_PREPARING))
        while not load.done():
            done, _ = await asyncio.wait({load}, timeout=_LOAD_HEARTBEAT_SECONDS)
            if not done:
                await emit(TranscriptionProgress(phase=PHASE_PREPARING))
        return await load

    async def run_session(
        self,
        config: SessionConfig,
        audio: AsyncIterator[PcmChunk],
        sink: EventSink,
    ) -> None:
        emit = LanguageReport(sink)
        fmt = config.audio_format
        if fmt.channels != 1 or fmt.sample_width_bytes != 2 or fmt.sample_rate_hz != WHISPER_RATE:
            await emit(
                TranscriptionError(
                    code="unsupported_audio_format",
                    message=f"need {WHISPER_RATE} Hz mono S16LE, got "
                    f"{fmt.sample_rate_hz} Hz {fmt.channels}ch "
                    f"{8 * fmt.sample_width_bytes}-bit",
                )
            )
            return
        if config.output_language is not None and _iso639_1(config.output_language) != _iso639_1(
            config.language
        ):
            await emit(
                TranscriptionError(
                    code="unsupported_translation",
                    message="this engine transcribes; it does not translate",
                )
            )
            return

        try:
            model = await self._load_with_heartbeat(emit)
        except Exception as exc:
            await emit(_failed(exc))
            return
        await emit(TranscriptionProgress(phase=PHASE_READY))
        try:
            finals = await self._run_batch_session(model, config, audio, emit)
        except Exception as exc:
            if isinstance(exc, NpuError):
                await self._drop(model)
            await emit(_failed(exc))
            return
        for final in finals:
            await emit(final)
        await emit(TranscriptionDone(text="".join(f.text for f in finals)))

    async def _run_batch_session(
        self,
        model: _Model,
        config: SessionConfig,
        audio: AsyncIterator[PcmChunk],
        emit: LanguageReport,
    ) -> list[TranscriptionFinal]:
        """Decode each region once, prompted with the text committed so far,
        and collect one committed final per region for the end. The decoder
        cannot time its words, so each is stamped with its region's span:
        the loop then holds nothing back at a forced cut and deduplicates the
        overlap by text."""
        from myna.testbed.streaming.batch import ONE_WINDOW, run_deferred_batch

        tokenizer = model.tokenizer
        language = self._language_token(tokenizer, config.language)
        prompt = (prompt_with_keywords(config.prompt, config.keywords) or "").strip()
        context = tokenizer.encode(" " + prompt) if prompt else []
        granularity = config.timestamp_granularity
        corrector = keyword_corrector(config.keywords)
        region: list[tuple[Window, list[Word], str, str]] = []
        finals: list[TranscriptionFinal] = []

        def decode(samples: NDArray[np.float32], offset: float) -> Hypothesis:
            nonlocal language
            region.clear()
            speech = self._speech_filter(samples)
            if not len(speech):
                return Hypothesis(words=[])
            with model.lock:
                window = model.decoder.decode(
                    model.engine,
                    log_mel(speech),
                    language=language,
                    prompt=context[-PROMPT_TOKENS:],
                )
                text = tokenizer.decode(window.tokens)
                if config.keywords and not window.silent:
                    text = _with_keywords(model, window, config.keywords, corrector)
            if language is None:
                language = window.language
            if window.silent:
                return Hypothesis(words=[])
            end = offset + len(samples) / WHISPER_RATE
            words = [Word(piece, offset, end) for piece in _UNALIGNED_WORD.findall(text)]
            heard = tokenizer.language_code(window.language)
            emit.hear(heard)
            region.append((window, words, text, heard))
            return Hypothesis(words=words)

        async def on_commit(_text: str, committed: list[Word]) -> None:
            """``committed`` is the last region's words less those its overlap
            repeated."""
            ((window, words, said, spoken),) = region
            region.clear()
            if len(committed) == len(words) and said == tokenizer.decode(window.tokens):
                tokens = list(window.tokens)
                text = said.rstrip()
            else:
                text = "".join(w.text for w in committed).rstrip()
                tokens = tokenizer.encode(text)
            if not finals:
                text = text.lstrip()
            context.extend(tokens)
            span = Segment(words[0].start, words[0].end, text, window.avg_logprob)
            segments = (span,) if granularity is not None else ()
            finals.append(TranscriptionFinal(text=text, segments=segments, language=spoken))

        await run_deferred_batch(audio, emit, decode, on_commit, bounds=ONE_WINDOW)
        return finals

    @staticmethod
    def _language_token(tokenizer: Tokenizer, language: str | None) -> int | None:
        code = _iso639_1(language)
        if code is None:
            return None
        token = tokenizer.language_token(code)
        if token is None:
            raise ValueError(f"Whisper does not know the language {language!r}")
        return token


def _with_keywords(
    model: _Model,
    window: Window,
    keywords: tuple[str, ...],
    corrector: KeywordCorrector | None,
) -> str:
    """``window``'s text with keyword near misses the decoder nearly supports
    folded in (`scored_near_misses`, scored over the window the engine still
    holds, so call it under the model's lock right after the decode), then
    the corrector's rewrites. The Whisper rules: the decode itself never sees
    the keywords (server/.kb/model-evaluation.md)."""
    tokenizer = model.tokenizer
    words, confidences = _words(tokenizer, window)

    def score(texts: list[str]) -> list[float]:
        encoded = [tokenizer.encode(" " + t) for t in texts]
        return model.decoder.score(model.engine, window.language, encoded)

    for first, end, text in sorted(scored_near_misses(words, keywords, score), reverse=True):
        words[first:end] = [text]
        confidences[first:end] = [1.0]
    if corrector is not None:
        for first, end, text in reversed(corrector.corrections(words, confidences)):
            words[first:end] = [text]
            confidences[first:end] = [1.0]
    return "".join(words)


def _words(tokenizer: Tokenizer, window: Window) -> tuple[list[str], list[float]]:
    """The window's words, each with its leading space, and each word's least
    likely token's probability. A token belongs to every word its decoded
    characters touch: byte-level pieces of one character decode together."""
    ends = [len(tokenizer.decode(window.tokens[: i + 1])) for i in range(len(window.tokens))]
    words: list[str] = []
    confidences: list[float] = []
    for match in _UNALIGNED_WORD.finditer(tokenizer.decode(window.tokens)):
        start = match.start() + len(match.group()) - len(match.group().lstrip())
        touching = [
            p
            for p, b, e in zip(window.probabilities, [0, *ends], ends, strict=False)
            if b < match.end() and e > start
        ]
        words.append(match.group())
        confidences.append(min(touching, default=1.0))
    return words, confidences


def _failed(exc: Exception) -> TranscriptionError:
    message = str(exc) if isinstance(exc, NpuUnusable) else f"{type(exc).__name__}: {exc}"
    return TranscriptionError(code="inference_failed", message=message)
