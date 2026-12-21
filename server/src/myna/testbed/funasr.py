"""FunASR / SenseVoice-Small adapter (feature 009).

CTC recognition via ONNX Runtime, batch or chunked-commit streaming.
Multilingual: auto/zh/en/yue/ja/ko with auto-detection as default. Punctuated
and truecased output, natively: the
``textnorm`` flag is a prompt token the encoder consumes, and ``withitn`` makes
the same CTC head emit punctuation and casing for free (see ``textnorm`` on the
constructor). Both wire dialects supported unchanged through the existing codec.

The runtime is the ``funasr-onnx`` PyPI package (MIT, Alibaba DAMO Academy) —
ONNX Runtime + kaldi-native-fbank + sentencepiece, no torch/NeMo. Model
artifacts are staged from ModelScope at component-build time.

Requires the ``funasr`` extra: ``uv sync --extra funasr``.
"""

from __future__ import annotations

import asyncio
import gc
import os
import re
from collections.abc import AsyncIterator, Callable
from pathlib import Path
from typing import Any

import numpy as np
from numpy.typing import NDArray

from myna.core import (
    PHASE_PREPARING,
    PHASE_READY,
    AudioFormat,
    Capabilities,
    Disposition,
    EventSink,
    PcmChunk,
    Segment,
    SessionConfig,
    TranscriptionDone,
    TranscriptionError,
    TranscriptionEvent,
    TranscriptionFinal,
    TranscriptionProgress,
)
from myna.core.language import LanguageReport
from myna.core.session import COMMIT_EARLY
from myna.testbed.adapter import Candidate, runtime_versions
from myna.testbed.keyword_acoustic import LETTER, CtcKeywords, CtcToken, greedy
from myna.testbed.keyword_bias import keyword_corrector
from myna.testbed.streaming.strategies import (
    SC_ARM_S,
    SC_FORCE_CUT_S,
    SC_SILENCE_CUT_S,
    UNSPACED_CHARS,
    Hypothesis,
    Word,
)

FUNASR_RATE = 16_000
FUNASR_FORMAT = AudioFormat(sample_rate_hz=FUNASR_RATE, channels=1, sample_width_bytes=2)

# SenseVoice's lid_dict (https://github.com/FunAudioLLM/SenseVoice) less
# English: it garbles it, so Myna does not offer it. English words inside
# Chinese speech decode as before under zh or auto.
_LANGUAGES = ("auto", "zh", "yue", "ja", "ko")

# Warm-up uses identical parameters to the reference MyVoiceTyping app
# (research.md Decision 8).
_WARMUP_SECONDS = 6.0
_WARMUP_AMPLITUDE = 50.0
_WARMUP_SEED = 0

_LOAD_HEARTBEAT_SECONDS = 2.0

STREAM_OVERLAP_S = 1.0
# The cuts of a session that asks to commit early (captions): any gap past 3 s
# cuts, and 5 s at most where none is heard, as under music. Measured
# 2026-12-21 on 12 FLEURS Mandarin clips joined into 146 s, the wait of a
# commit's oldest word from the start of its region: median 3.8 and longest
# 5.1 s, where the cuts of a dictation (15, 0.5 and 60 s) take 16.7 and 25.1 s.
# Against the transcripts, 29.8% of the characters were missing at the early
# cuts and 30.9% at the shipped ones: nothing was lost to the early cut.
EARLY_ARM_S = 3.0
EARLY_SILENCE_CUT_S = 0.2
EARLY_FORCE_CUT_S = 5.0
# SenseVoice writes a word ("I.", "Yeah.", a Hangul syllable) for silence, and a
# streamed window is mostly silence at its edges: the lead before the first
# word and the pause after the last. A frame is speech above this share of
# the window's loud frames, at least ``_SPEECH_FLOOR_RMS`` (digital silence and
# dither sit below it), and a decode sees the span of speech plus a margin. The
# floor is no higher because quiet recordings are speech: FLEURS English peaks
# at an RMS of 0.002-0.004, and SenseVoice reads it. Room tone and clicks are
# for ``_is_speech``.
_TRIM_FRAME = 320
_SPEECH_FLOOR_RMS = 0.0005
_SPEECH_SHARE = 0.1
_TRIM_MARGIN_FRAMES = 10
# A decode SenseVoice itself calls something else than speech: ``nospeech``
# as its language. Its audio events other than ``Speech`` (the model's
# catch-all, also given to clicks, so it proves nothing) are only a doubt, as
# the model gives them to speech with a sound before it too: a dictation
# opens with the start cue the microphone hears, and SenseVoice read the
# whole span as BGM, at 0.92-0.98 confidence and 17 characters of the right
# text, depending on the silence between the cue and the first word.
_EVENT_TAGS = frozenset({"BGM", "Applause", "Event_UNK", "Speech_Noise"})
# What is left for a click or a transient is one or two words the model has
# little faith in ("Yeah." at a mean peak of 0.4-0.67, measured on synthetic
# clicks and music); speech of that length peaks above 0.9 or runs longer.
_STRAY_WORDS = 2
_STRAY_CONFIDENCE = 0.7
PARTIAL_CADENCE_S = 0.5
_PROGRESS_INTERVAL_S = 1.0

# Tag stripping regex matches the reference app's rich_transcription_postprocess
# (research.md Decision 6): removes <|zh|>, <|HAPPY|>, <|nospeech|>, etc.
_TAG_RE = re.compile(r"<\|.*?\|>")
_LANGUAGE_TAG = re.compile(r"\s*<\|([a-z]{2,3})\|>")
_REPEATED_COMMA = re.compile(",{2,}")

_BPE_FILE = "chn_jpn_yue_eng_ko_spectok.bpe.model"

_UNSPACED_RE = re.compile(f"[{UNSPACED_CHARS}]")
_TOKEN_RE = re.compile(f"\\s*(?:[{UNSPACED_CHARS}]|[^\\s{UNSPACED_CHARS}]+)")


def _default_model_dir() -> str:
    """The ModelScope cache snapshot staged by ``dev/fetch_funasr_model.py``.

    Offline by contract: the adapter never downloads at
    session time. ``funasr_onnx``'s own auto-download fallback is never
    exercised — it requires modelscope at runtime (not a server dep) and
    raises a bare string on failure, which is the TypeError seen when the
    dir doesn't exist locally. Mirrors parakeet.py's ``_default_model_dir``.
    """
    cache = Path(os.environ.get("MODELSCOPE_CACHE") or (Path.home() / ".cache" / "modelscope"))
    for pattern in (
        "models/*SenseVoiceSmall*/snapshots/*",  # botaruibo--SenseVoiceSmall-onnx
        "models/*/SenseVoiceSmall*/snapshots/*",  # botaruibo/SenseVoiceSmall-onnx
    ):
        for snapshot in sorted(cache.glob(pattern), reverse=True):
            if (snapshot / _BPE_FILE).is_file():
                return str(snapshot)
    raise FileNotFoundError(
        f"SenseVoice-Small ONNX not staged under {cache / 'models'} — "
        f"fetch it with: uv run python dev/fetch_funasr_model.py"
    )


class FunasrAdapter:
    """SenseVoice-Small ONNX behind ``SttService``."""

    def __init__(
        self,
        model_dir: str | None = None,
        *,
        language: str = "auto",
        textnorm: str = "withitn",
        streaming: bool = False,
        stream_arm_s: float = SC_ARM_S,
        stream_silence_cut_s: float = SC_SILENCE_CUT_S,
        stream_force_cut_s: float = SC_FORCE_CUT_S,
        stream_partial_cadence_s: float = PARTIAL_CADENCE_S,
    ) -> None:
        """``textnorm`` selects the decoder prompt, and with it whether the
        transcript is punctuated.

        SenseVoice takes it as an input tensor beside ``language`` (see
        ``funasr_onnx.SenseVoiceSmall.__call__``), so it conditions the one CTC
        head rather than adding a stage: ``withitn`` costs nothing and returns
        punctuation *and* capitalisation. Measured 2026-09-08 over 62.2 s of
        corpus/english, interleaved (RTF): woitn 0.0167/0.0172 against withitn
        0.0169/0.0165 - inside run-to-run spread.

        It is the default because dictation output that has to be punctuated by
        hand is not finished output, and this backend is the only one that can
        punctuate Chinese. The cost is that the flag is one flag: ITN rides
        along, so "twenty twenty five" commits as "2025". That trade was taken
        knowingly (009 research.md Decision 5, which measured CER as a wash:
        13.21 % woitn against 13.81 % withitn); ``woitn`` remains for callers
        who want the spoken form and will accept unpunctuated text with it.
        """
        if language not in _LANGUAGES:
            raise ValueError(f"language must be one of {_LANGUAGES}, got {language!r}")
        if textnorm not in ("woitn", "withitn"):
            raise ValueError(f"textnorm must be 'woitn' or 'withitn', got {textnorm!r}")
        self._model_dir = model_dir
        self._streaming = streaming
        self._stream_arm_s = stream_arm_s
        self._stream_silence_cut_s = stream_silence_cut_s
        self._stream_force_cut_s = stream_force_cut_s
        self._stream_partial_cadence_s = stream_partial_cadence_s
        self._language = language
        self._textnorm = textnorm
        self._model: Any | None = None
        self._model_lock = asyncio.Lock()
        self._ctc_cache: tuple[tuple[str, ...], CtcKeywords] | None = None

    # ------------------------------------------------------------------
    # Adapter protocol
    # ------------------------------------------------------------------

    @property
    def streaming(self) -> bool:
        return self._streaming

    @property
    def candidate(self) -> Candidate:
        label = (
            os.path.basename(self._model_dir.rstrip("/")) if self._model_dir else "sensevoice-small"
        )
        return Candidate(
            model=label,
            engine="funasr-onnx-cpu",
            streaming_strategy="chunked-commit" if self._streaming else "commit-on-finalize",
        )

    def capabilities(self) -> Capabilities:
        return Capabilities(
            models=(self.candidate.model,),
            languages=_LANGUAGES,
            input_formats=(FUNASR_FORMAT,),
            # Not a property of the weights but of the prompt they are given:
            # woitn decodes the same model to unpunctuated, uncased text.
            punctuation=self._textnorm == "withitn",
            translation=False,
            keywords=True,
            streaming=self.streaming,
            timestamps=True,
            runtime={
                **runtime_versions(("funasr_onnx", "funasr-onnx"), ("onnxruntime", "onnxruntime")),
                "execution_provider": "CPUExecutionProvider",
            },
        )

    # ------------------------------------------------------------------
    # Model lifecycle (T27 idle-unload compatible)
    # ------------------------------------------------------------------

    async def _load_model(self) -> Any:
        async with self._model_lock:
            if self._model is not None:
                return self._model
            from funasr_onnx import SenseVoiceSmall

            # Always an existing local dir — an explicit --model path, or
            # the pre-staged cache snapshot. Never a repo id (see above).
            model_dir = self._model_dir or _default_model_dir()
            if not Path(model_dir).is_dir():
                raise FileNotFoundError(f"SenseVoice model dir not found: {model_dir}")

            # Auto-detect quantization (FR-016): prefer the int8 export.
            quantize = (Path(model_dir) / "model_quant.onnx").is_file()
            self._model = await asyncio.to_thread(
                SenseVoiceSmall,
                model_dir=model_dir,
                device_id="-1",
                quantize=quantize,
                # A small pool, not the machine's width. 0 would hand sizing
                # to ORT, which is also the only way ORT pins - but pinning
                # does not pay for the width it picks. Measured 2026-09-03
                # over 1020 s of corpus/english, interleaved (RTF): 4 ->
                # 0.0447, 8 -> 0.0443, explicit 16 -> 0.0467, 0 (ORT-sized
                # *and* pinned) -> 0.0499. Also funasr_onnx's own default,
                # so this is passed only to stop it drifting. See T65.
                intra_op_num_threads=4,
            )
        return self._model

    async def unload(self) -> None:
        """Release the ORT session (T27 idle-unload). Idempotent."""
        async with self._model_lock:
            self._model = None
        gc.collect()

    # ------------------------------------------------------------------
    # Warm-up (FR-009)
    # ------------------------------------------------------------------

    async def _warm_up(self) -> None:
        """Run one inference with synthetic noise so ORT graph-optimization
        costs are paid during ``preparing``, not the first real utterance.

        Parameters match the reference MyVoiceTyping app exactly
        (research.md Decision 8): 6 s low-amplitude Gaussian noise, seed=0.
        """
        rng = np.random.default_rng(_WARMUP_SEED)
        synth = (
            rng.standard_normal(int(FUNASR_RATE * _WARMUP_SECONDS)) * _WARMUP_AMPLITUDE
        ).astype(np.float32)
        model = self._model
        if model is None:
            raise AssertionError("Invariant failed: model is not None")
        await asyncio.to_thread(model, synth)
        # SenseVoice output includes noise/empty tags; discard.

    # ------------------------------------------------------------------
    # Session (FR-001: myna.core session contract)
    # ------------------------------------------------------------------

    async def _load_model_with_heartbeat(self, emit: EventSink) -> Any:
        load = asyncio.ensure_future(self._load_model())
        await emit(TranscriptionProgress(phase=PHASE_PREPARING))
        while not load.done():
            done, _ = await asyncio.wait({load}, timeout=_LOAD_HEARTBEAT_SECONDS)
            if not done:
                await emit(TranscriptionProgress(phase=PHASE_PREPARING))
        model = await load
        await self._warm_up()
        await emit(TranscriptionProgress(phase=PHASE_READY))
        return model

    async def run_session(
        self,
        config: SessionConfig,
        audio: AsyncIterator[PcmChunk],
        sink: EventSink,
    ) -> None:
        emit = LanguageReport(sink)
        fmt = config.audio_format
        # Audio-push invariant (FR-002): reject off-format, never resample.
        if fmt.channels != 1 or fmt.sample_width_bytes != 2 or fmt.sample_rate_hz != FUNASR_RATE:
            await emit(
                TranscriptionError(
                    code="unsupported_audio_format",
                    message=(
                        f"need {FUNASR_RATE} Hz mono S16LE, got "
                        f"{fmt.sample_rate_hz} Hz {fmt.channels}ch "
                        f"{8 * fmt.sample_width_bytes}-bit"
                    ),
                )
            )
            return

        try:
            await self._load_model_with_heartbeat(emit)
            # Ready AFTER warm-up — the client gates on it.

            language = self._session_language(config.language)
            if config.streams(self._streaming):
                await self._run_streaming_session(
                    audio,
                    emit,
                    config.keywords,
                    language,
                    timestamp_granularity=config.timestamp_granularity,
                    early=config.commit == COMMIT_EARLY,
                )
                return
            # Batch: nothing is shown until the audio ends, but the decode
            # runs over bounded regions (streaming.batch).
            segments: list[Segment] = []
            text = await self._run_batch_session(
                audio,
                emit,
                config.keywords,
                language,
                timestamp_granularity=config.timestamp_granularity,
                collected_segments=segments,
            )
            segs = tuple(segments)
            # Silence decodes to control tags alone, leaving nothing to commit.
            # An empty final is not harmless: the harness counts it as a
            # committed segment and dates time_to_first_final from it. Same
            # guard as the whisper adapter.
            if text:
                await emit(
                    TranscriptionFinal(text=text, segments=segs, disposition=Disposition.COMMITTED)
                )
            await emit(TranscriptionDone(text=text, segments=segs))
        except Exception as exc:
            await emit(
                TranscriptionError(
                    code="inference_failed",
                    message=f"{type(exc).__name__}: {exc}",
                )
            )

    def _session_language(self, spoken: str | None) -> str:
        """The language SenseVoice is told: the constructor's when it names
        one, else the session's spoken language when SenseVoice has it. Left to
        detect it, a window of a second or two is often taken for English."""
        if self._language != "auto" or not spoken:
            return self._language
        base = spoken.replace("_", "-").split("-")[0].lower()
        return base if base in _LANGUAGES else "auto"

    def _hypothesis_decoder(
        self,
        keywords: tuple[str, ...],
        language: str,
        heard: LanguageReport,
        *,
        trim: bool = False,
    ) -> tuple[
        Callable[[NDArray[np.float32], float], Hypothesis],
        Callable[[str], None],
    ]:
        """``decode`` for the streaming loop, and the callback that tells it
        what was committed last.

        SenseVoice gives no timestamps, so a region's words carry its whole
        span: a forced cut holds none of them back and its overlap is
        deduplicated on text alone. The text a decode starts is joined to what
        is already committed with a space unless the text on either side of the
        join is written without spaces (Chinese, Japanese). ``trim`` decodes
        only the span of speech in a region, and nothing at all for a region
        without any."""
        last_char = ""

        def decode(samples: NDArray[np.float32], offset: float) -> Hypothesis:
            end = offset + len(samples) / FUNASR_RATE
            if trim:
                samples = _speech_span(samples)
            raw, confidence = (
                self._decode(samples, keywords, language) if len(samples) else ("", None)
            )
            text = _strip_tags(raw)
            if not any(c.isalnum() for c in text):  # punctuation alone is silence
                return Hypothesis()
            if not _is_speech(raw, text, confidence):
                return Hypothesis()
            if (tag := _LANGUAGE_TAG.match(raw)) is not None:
                heard.hear(tag.group(1))
            tokens = _TOKEN_RE.findall(text)
            if last_char and not _UNSPACED_RE.match(last_char) and not _UNSPACED_RE.match(text[0]):
                tokens[0] = " " + tokens[0]
            # SenseVoice has no native word timestamps; spread tokens linearly
            # across [offset, end] by character length so speaker diarization
            # can attribute turns within a chunk rather than collapsing all
            # words onto one speaker.
            total_chars = sum(max(1, len(t)) for t in tokens)
            span = max(0.0, end - offset)
            pos = 0
            words: list[Word] = []
            for token in tokens:
                w = max(1, len(token))
                t0 = offset + span * (pos / total_chars)
                pos += w
                t1 = offset + span * (pos / total_chars)
                words.append(Word(token, t0, t1))
            return Hypothesis(words=words)

        def committed(text: str) -> None:
            nonlocal last_char
            last_char = text[-1] if text else last_char

        return decode, committed

    async def _run_batch_session(
        self,
        audio: AsyncIterator[PcmChunk],
        emit: LanguageReport,
        keywords: tuple[str, ...] = (),
        language: str = "auto",
        *,
        timestamp_granularity: str | None = None,
        collected_segments: list[Segment] | None = None,
    ) -> str:
        """Decode bounded regions and return their joined, tag-free text."""
        from myna.testbed.streaming.batch import run_deferred_batch
        from myna.testbed.streaming.loop import words_to_segments

        decode, committed = self._hypothesis_decoder(keywords, language, emit)
        parts: list[str] = []

        async def on_commit(text: str, words: list[Word]) -> None:
            parts.append(text)
            committed(text)
            if collected_segments is not None:
                collected_segments.extend(words_to_segments(words, text, timestamp_granularity))

        await run_deferred_batch(audio, emit, decode, on_commit)
        return "".join(parts)

    async def _run_streaming_session(
        self,
        audio: AsyncIterator[PcmChunk],
        emit: LanguageReport,
        keywords: tuple[str, ...] = (),
        language: str = "auto",
        *,
        timestamp_granularity: str | None = None,
        early: bool = False,
    ) -> None:
        """Chunked commit, as Parakeet and IndicConformer do it: a pause past
        the arm point cuts the audio, each region is decoded once and committed
        wholesale, and between cuts the uncommitted window is re-decoded for
        unstable display text. SenseVoice is non-autoregressive and runs at an
        RTF of ~0.017, so the re-decode is cheap, while decode-once commits keep
        streamed CER at batch parity."""
        from myna.testbed.streaming.loop import run_streaming_loop
        from myna.testbed.streaming.strategies import SilenceCut

        decode, committed = self._hypothesis_decoder(keywords, language, emit, trim=True)

        async def observe(event: TranscriptionEvent) -> None:
            if isinstance(event, TranscriptionFinal) and event.disposition == Disposition.COMMITTED:
                committed(event.text)
            await emit(event)

        segments: list[Segment] = []
        arm, silence, force = (
            self._stream_arm_s,
            self._stream_silence_cut_s,
            self._stream_force_cut_s,
        )
        if early:
            arm, silence, force = (
                min(arm, EARLY_ARM_S),
                min(silence, EARLY_SILENCE_CUT_S),
                min(force, EARLY_FORCE_CUT_S),
            )
        transcript = await run_streaming_loop(
            audio,
            observe,
            decode,
            SilenceCut(arm_seconds=arm, silence_cut_seconds=silence, force_cut_seconds=force),
            cadence_seconds=_PROGRESS_INTERVAL_S,
            window_cap_seconds=force + 5.0,
            overlap_seconds=STREAM_OVERLAP_S,
            partial_cadence_seconds=self._stream_partial_cadence_s or None,
            silence_cut_overlap=False,
            timestamp_granularity=timestamp_granularity,
            collected_segments=segments,
        )
        await emit(TranscriptionDone(text=transcript, segments=tuple(segments)))

    # ------------------------------------------------------------------
    # Decode
    # ------------------------------------------------------------------

    def _decode(
        self, samples: NDArray[np.float32], keywords: tuple[str, ...], language: str
    ) -> tuple[str, float | None]:
        """Run SenseVoiceSmall(waveform) with language + textnorm. Returns
        the raw model output (control tags intact, stripped by the caller) and
        the mean peak probability of its text tokens, None when the model
        does not expose its logits."""
        model = self._model
        if model is None:
            raise AssertionError("Invariant failed: model is not None")
        if keywords or hasattr(model, "infer"):
            return self._decode_toward(model, samples, keywords, language)
        result = model(
            samples,
            language=language,
            textnorm=self._textnorm,
        )
        # SenseVoiceSmall returns list[str]; take first element.
        if isinstance(result, list):
            return (result[0] if result else ""), None
        return str(result), None

    def _decode_toward(
        self, model: Any, samples: NDArray[np.float32], keywords: tuple[str, ...], language: str
    ) -> tuple[str, float | None]:
        """``SenseVoiceSmall.__call__``'s steps, keeping the CTC output to
        read its confidence and to correct toward ``keywords``: Han, kana and
        Hangul ones scored against the audio (keyword_acoustic), the rest by
        Parakeet's text correction on the tokens' peak probabilities.
        Uncorrected output is the library's own text."""
        tag, textnorm = model.read_tags(language, self._textnorm)
        feats, feats_len = model.extract_feat(model.load_data(samples))
        logits, lengths = model.infer(
            feats, feats_len, np.array(tag, dtype=np.int32), np.array(textnorm, dtype=np.int32)
        )
        x = np.asarray(logits[0, : int(lengths[0])], dtype=np.float32)
        log_probs = x - x.max(-1, keepdims=True)
        log_probs -= np.log(np.exp(log_probs).sum(-1, keepdims=True))
        sp = model.tokenizer.sp
        decoded = greedy(log_probs, model.blank_id)
        tokens = [
            CtcToken(i, sp.id_to_piece(i).replace("\u2581", " "), a, b) for i, a, b, _ in decoded
        ]
        pieces = [t.piece for t in tokens]
        confidences = [peak for *_, peak in decoded]
        body = [
            peak
            for t, peak in zip(tokens, confidences, strict=True)
            if not t.piece.startswith("<|")
        ]
        mean_peak = float(np.mean(body)) if body else None
        changed = False
        scored = self._ctc_keywords(keywords, sp, model.blank_id)
        spans = scored.corrections(tokens, log_probs) if scored else []
        for first, end, keyword in reversed(spans):
            run = "".join(pieces[first:end])
            space = " " if run.startswith(" ") else ""
            if keyword.islower() and run.strip()[:1].isupper():
                keyword = keyword[0].upper() + keyword[1:]
            pieces[first:end] = [space + keyword]
            confidences[first:end] = [1.0]
            changed = True
        corrector = keyword_corrector([k for k in keywords if not LETTER.search(k)])
        if corrector is not None:
            corrected, _ = corrector.correct(pieces, [0.0] * len(pieces), confidences)
            changed = changed or corrected != pieces
            pieces = corrected
        if not changed:
            return str(model.tokenizer.decode([i for i, *_ in decoded])), mean_peak
        return "".join(pieces).strip(), mean_peak

    def _ctc_keywords(self, keywords: tuple[str, ...], sp: Any, blank: int) -> CtcKeywords:
        """The session's keywords in this model's tokens, rebuilt only when
        they change."""
        cached = self._ctc_cache
        if cached is None or cached[0] != keywords:
            unk = sp.unk_id()

            def encode(text: str) -> tuple[int, ...] | None:
                ids = tuple(i for i in sp.encode(text) if sp.id_to_piece(i) != "\u2581")
                return None if not ids or unk in ids else ids

            def encode_word(text: str) -> tuple[int, ...] | None:
                ids = tuple(sp.encode(text))
                return None if not ids or unk in ids else ids

            cached = (
                keywords,
                CtcKeywords(keywords, encode, blank=blank, encode_word=encode_word),
            )
            self._ctc_cache = cached
        return cached[1]


# ------------------------------------------------------------------
# Helpers
# ------------------------------------------------------------------


def _speech_span(samples: NDArray[np.float32]) -> NDArray[np.float32]:
    """``samples`` cut to the frames of speech and a margin beside them, empty
    when no frame is speech."""
    frames = len(samples) // _TRIM_FRAME
    if not frames:
        return samples[:0]
    rms = np.sqrt(
        np.mean(samples[: frames * _TRIM_FRAME].reshape(frames, _TRIM_FRAME) ** 2, axis=1)
    )
    threshold = max(_SPEECH_FLOOR_RMS, _SPEECH_SHARE * float(np.percentile(rms, 90)))
    loud = np.flatnonzero(rms > threshold)
    if not len(loud):
        return samples[:0]
    first = max(0, int(loud[0]) - _TRIM_MARGIN_FRAMES) * _TRIM_FRAME
    last = (int(loud[-1]) + 1 + _TRIM_MARGIN_FRAMES) * _TRIM_FRAME
    return samples[first : min(last, len(samples))]


def _is_speech(raw: str, text: str, confidence: float | None) -> bool:
    """Whether a decode is speech: not ``nospeech`` to SenseVoice, and neither
    a stray word or two nor an audio event it has little faith in."""
    tags = {t[2:-2] for t in _TAG_RE.findall(raw)}
    if "nospeech" in tags:
        return False
    event = bool(tags & _EVENT_TAGS)
    if confidence is None:
        return not event
    if sum(any(c.isalnum() for c in t) for t in _TOKEN_RE.findall(text)) <= _STRAY_WORDS:
        return confidence >= _STRAY_CONFIDENCE and not event
    return confidence >= _STRAY_CONFIDENCE or not event


def _strip_tags(text: str) -> str:
    """SenseVoice's text without its control tags. A spoken "comma" is written
    as the mark beside the one its pause gets: one comma is kept."""
    if not text:
        return ""
    return _REPEATED_COMMA.sub(",", _TAG_RE.sub("", text)).strip()
