"""NVIDIA Nemotron cache-aware streaming behind ``SttService``, on ONNX
Runtime with no torch.

A natively streaming transducer: each encoder step takes one chunk of new
audio (0.56 s at right context 6), carries its attention and convolution
caches into the next, and its tokens are never revised. So every token commits
the step it is decoded, a word lands about half a second after it is spoken,
and a step costs the same at minute one as at minute sixty.

The model directory, as ``dev/nemotron/export_nemotron_onnx.py`` and
``dev/nemotron/raw_mel.py`` leave it:

- ``encoder-model[.int8].onnx``: cache-aware encoder, fixed to one chunk shape
  with ``drop_extra_pre_encoded`` baked in, so every step, the first included,
  is stepped NeMo's ``pad_and_drop_preencoded`` way.
- ``decoder_joint-model[.int8].onnx``: RNN-T prediction net and joint.
- ``mel.onnx``: raw log-mel (Nemotron's preprocessor is ``normalize: NA``).
- ``prompt-model.onnx``: the 3.5 models' language conditioning, absent on
  the English one.
- ``vocab.txt``, ``config.json``: tokens (blank last) and the streaming shape.

The int8 graphs are used when present. Checked against NeMo on 2026-11-02 with
``dev/nemotron/parity.py`` (git show ee25a97a:dev/nemotron/parity.py): fp32
token-identical over whole clips; the int8 export (the encoder's MatMuls
only) scores within noise of fp32 at 0.2 core.

Needs onnxruntime alone; the ``parakeet`` extra carries the same pin.
"""

from __future__ import annotations

import asyncio
import gc
import json
import os
import re
from collections.abc import AsyncIterator, Awaitable, Callable
from dataclasses import dataclass, field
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
    TranscriptionFinal,
    TranscriptionProgress,
)
from myna.core.language import LanguageReport
from myna.testbed.adapter import Candidate, runtime_versions

RATE = 16_000
FORMAT = AudioFormat(sample_rate_hz=RATE, channels=1, sample_width_bytes=2)

# Audio appended at the end so the last words get the right context they wait
# for: 6 frames of right context at 8x subsampling is 0.48 s, and a chunk
# boundary can add up to 0.56 s more.
FLUSH_S = 2.0

# NeMo's greedy RNN-T default: tokens one encoder frame may emit.
MAX_SYMBOLS = 10

# Two threads for the encoder: under torch, four spun for 4.6x the CPU for
# the same latency (captions feasibility run, 2026-11-02).
ENCODER_THREADS = 2

_LOAD_HEARTBEAT_S = 2.0

# The 3.5 models write the language after terminal punctuation ("<fr-FR>")
# even when it is set, as a word of its own: its leading space goes with it,
# or "friend? <en-US> He" reads "friend?  He".
_LANGUAGE_TAG = re.compile(r" ?<[a-z]{2,3}-[A-Z]{2}>")

# The languages the 3.5 model card lists, in its order. Its prompt dictionary
# has slots for 84; the rest were not trained.
MULTILINGUAL = (
    "en", "es", "de", "fr", "it", "ar", "ja", "ko", "pt", "ru", "hi", "zh",
    "vi", "he", "nl", "cs", "da", "pl", "no", "sv", "th", "tr", "bg", "el",
    "et", "fi", "hr", "hu", "lt", "lv", "ro", "sk", "uk", "mt", "sl",
)  # fmt: skip


def prompt_index(prompts: dict[str, int], language: str | None) -> int | None:
    """The prompt for a session's language: the key itself ("fr", "pt-BR"),
    else the dictionary's first locale of that language ("ja" -> "ja-JP");
    None for one the model was not trained on."""
    if not language:
        return None
    if language in prompts:
        return prompts[language]
    code = language.split("-")[0].lower()
    if code not in MULTILINGUAL:
        return None
    return next((i for key, i in prompts.items() if key.split("-")[0] == code), None)


Floats = NDArray[np.float32]


class MelStream:
    """Log-mel frames over a growing signal, each identical to the frame a
    pass over the whole signal gives it.

    ``mel(samples)`` returns (features, frames) for a centred STFT, frame k
    centred on sample k * hop. A frame is computed once its window lies wholly
    in the audio, from a slice that starts whole hops before it, so neither
    the slice's edge padding nor a filter's warm-up at its first sample can
    reach it.
    """

    def __init__(self, mel: Callable[[Floats], Floats], hop: int, n_fft: int) -> None:
        self._mel = mel
        self._hop = hop
        self._half = n_fft // 2
        self._context = (
            -(-self._half // hop) + 1
        )  # hops the window reaches, and one for a pre-emphasis tap
        self._audio = np.zeros(0, np.float32)
        self._audio_origin = 0  # samples trimmed from the front
        self._frames: Floats | None = None
        self.origin = 0  # frame index of the first frame kept
        self.count = 0  # frames computed

    def push(self, samples: Floats) -> None:
        self._audio = np.concatenate([self._audio, samples])
        total = self._audio_origin + len(self._audio)
        if total < self._half:
            return
        ready = (total - self._half) // self._hop + 1
        if ready <= self.count:
            return
        lo = max(0, (self.count - self._context) * self._hop)
        feats = self._mel(self._audio[lo - self._audio_origin :])
        first = (self.count * self._hop - lo) // self._hop
        new = feats[:, first : first + ready - self.count]
        self._frames = new if self._frames is None else np.concatenate([self._frames, new], axis=1)
        self.count = ready
        drop = max(0, (self.count - self._context) * self._hop - self._audio_origin)
        self._audio = self._audio[drop:]
        self._audio_origin += drop

    def frames(self, start: int, stop: int, features: int) -> Floats:
        """Frames [start, stop), zeros before the signal (NeMo pads the first
        chunk's pre-encode cache with zeros)."""
        lead = max(0, -start)
        if self._frames is None:
            got = np.zeros((features, 0), np.float32)
        else:
            got = self._frames[:, max(start, 0) - self.origin : stop - self.origin]
        if lead:
            got = np.concatenate([np.zeros((got.shape[0], lead), np.float32), got], axis=1)
        return got

    def release(self, before: int) -> None:
        """Forget frames before ``before``."""
        if self._frames is not None and before > self.origin:
            self._frames = self._frames[:, before - self.origin :]
            self.origin = before


@dataclass(frozen=True)
class Shape:
    """One encoder step's input: ``chunk`` new mel frames after
    ``pre_cache`` already seen."""

    chunk: int
    pre_cache: int
    features: int
    hop: int
    n_fft: int

    @classmethod
    def from_config(cls, config: dict[str, Any]) -> Shape:
        streaming, pre = config["streaming"], config["preprocessor"]

        def steady(value: int | list[int]) -> int:
            return value[1] if isinstance(value, list) else value

        return cls(
            chunk=steady(streaming["chunk_size"]),
            pre_cache=steady(streaming["pre_encode_cache_size"]),
            features=int(pre["features"]),
            hop=round(pre["window_stride"] * RATE),
            n_fft=int(pre["n_fft"]),
        )


JointFn = Callable[[Floats, int, tuple[Floats, Floats]], tuple[Floats, tuple[Floats, Floats]]]


@dataclass
class Decoder:
    """Greedy RNN-T state carried across steps."""

    blank: int
    state: tuple[Floats, Floats]
    prev: int = -1

    def __post_init__(self) -> None:
        if self.prev < 0:
            self.prev = self.blank

    def decode(self, frames: Floats, joint: JointFn) -> list[int]:
        """Tokens for encoder ``frames`` (features, time): at each frame,
        emit until blank or ``MAX_SYMBOLS``; only an emitted token advances
        the prediction net."""
        return [tok for tok, _ in self.decode_timed(frames, joint)]

    def decode_timed(self, frames: Floats, joint: JointFn) -> list[tuple[int, int]]:
        """Like ``decode``, pairing each emitted token with its encoder frame index."""
        tokens: list[tuple[int, int]] = []
        for t in range(frames.shape[1]):
            frame = frames[None, :, t : t + 1]
            for _ in range(MAX_SYMBOLS):
                logits, state = joint(frame, self.prev, self.state)
                token = int(np.argmax(logits))
                if token == self.blank:
                    break
                tokens.append((token, t))
                self.prev, self.state = token, state
        return tokens


def load_vocab(path: Path) -> list[str]:
    """Pieces by id from ``vocab.txt`` ("piece id" per line)."""
    pieces: dict[int, str] = {}
    for line in path.read_text(encoding="utf-8").splitlines():
        piece, _, index = line.rpartition(" ")
        pieces[int(index)] = piece
    return [pieces[i] for i in range(len(pieces))]


def detokenize(pieces: list[str], tokens: list[int]) -> str:
    """Text for ``tokens``, word starts as spaces, language tags dropped."""
    text = "".join(pieces[t] for t in tokens).replace("▁", " ")
    return _LANGUAGE_TAG.sub("", text)


def tagged_language(pieces: list[str], tokens: list[int]) -> str | None:
    """The language the model wrote after a sentence in ``tokens``, if it
    wrote one: "<fr-FR>" is "fr"."""
    text = "".join(pieces[t] for t in tokens).replace("▁", " ")
    found = _LANGUAGE_TAG.findall(text)
    return found[-1].strip(" <>") if found else None


def timed_tokens_to_words(
    pieces: list[str],
    timed_tokens: list[tuple[int, float, float]],
    max_time: float,
) -> list[Segment]:
    """Group timed SentencePiece tokens into monotonic word ``Segment``s
    clamped to ``[0.0, max_time]``."""
    words: list[Segment] = []
    cur_text: list[str] = []
    cur_start: float | None = None
    cur_end: float = 0.0
    prev_start: float = 0.0

    def flush() -> None:
        nonlocal cur_text, cur_start, cur_end, prev_start
        if cur_start is None:
            return
        cleaned = _LANGUAGE_TAG.sub("", "".join(cur_text)).strip()
        if cleaned:
            start = max(prev_start, min(cur_start, max_time))
            end = max(start, min(cur_end, max_time))
            words.append(Segment(start=start, end=end, text=cleaned))
            prev_start = start
        cur_text = []
        cur_start = None
        cur_end = 0.0

    for tok, start, end in timed_tokens:
        piece = pieces[tok]
        if piece.startswith("▁"):
            flush()
            body = piece[1:]
            if body:
                cur_text.append(body)
                cur_start = start
                cur_end = end
        else:
            if cur_start is None:
                cur_start = start
            cur_text.append(piece)
            cur_end = max(cur_end, end)
    flush()
    return words


class _Model:
    """The ONNX sessions, shared by every stream on this server."""

    def __init__(self, model_dir: Path, encoder_threads: int) -> None:
        import onnxruntime as ort

        def opts(threads: int) -> Any:
            o = ort.SessionOptions()
            o.intra_op_num_threads = threads
            o.inter_op_num_threads = 1
            return o

        def graph(stem: str, threads: int) -> Any:
            int8 = model_dir / f"{stem}.int8.onnx"
            path = int8 if int8.is_file() else model_dir / f"{stem}.onnx"
            return ort.InferenceSession(
                str(path), opts(threads), providers=["CPUExecutionProvider"]
            )

        self.config = json.loads((model_dir / "config.json").read_text())
        self.shape = Shape.from_config(self.config)
        self.pieces = load_vocab(model_dir / "vocab.txt")
        self.precision = "int8" if (model_dir / "encoder-model.int8.onnx").is_file() else "fp32"
        self.encoder = graph("encoder-model", encoder_threads)
        self.joint = graph("decoder_joint-model", 1)
        self.mel = ort.InferenceSession(
            str(model_dir / "mel.onnx"), opts(1), providers=["CPUExecutionProvider"]
        )
        prompt = model_dir / "prompt-model.onnx"
        self.prompt = (
            ort.InferenceSession(str(prompt), opts(1), providers=["CPUExecutionProvider"])
            if prompt.is_file()
            else None
        )
        self.prompts: dict[str, int] = self.config.get("prompts") or {}
        self.cache_shapes: dict[str, list[int]] = self.config["cache_shapes"]
        self.state_width = int(self.joint.get_inputs()[3].shape[-1])
        self.blank = len(self.pieces) - 1

    def log_mel(self, samples: Floats) -> Floats:
        (features,) = self.mel.run(
            ["features"],
            {"waveforms": samples[None], "waveforms_lens": np.array([len(samples)], np.int64)},
        )
        return np.asarray(features[0], np.float32)

    def joint_step(
        self, frame: Floats, prev: int, state: tuple[Floats, Floats]
    ) -> tuple[Floats, tuple[Floats, Floats]]:
        logits, _lengths, s1, s2 = self.joint.run(
            None,
            {
                "encoder_outputs": frame,
                "targets": np.array([[prev]], np.int32),
                "target_length": np.array([1], np.int32),
                "input_states_1": state[0],
                "input_states_2": state[1],
            },
        )
        return logits.reshape(-1), (s1, s2)

    def prompt_vector(self, language: str | None) -> Floats | None:
        """The one-hot language prompt for a 3.5 model; None for one without."""
        if self.prompt is None:
            return None
        width = int(self.prompt.get_inputs()[1].shape[-1])
        index = prompt_index(self.prompts, language)
        if index is None:
            index = self.prompts.get("auto", 0)
        vector = np.zeros((1, width), np.float32)
        vector[0, index] = 1.0
        return vector


@dataclass
class Stream:
    """One session: its mel, encoder caches and decoder state."""

    model: _Model
    prompt: Floats | None = None
    mel: MelStream = field(init=False)
    decoder: Decoder = field(init=False)
    caches: dict[str, NDArray[Any]] = field(init=False)
    next_frame: int = 0
    heard: str | None = None
    audio_samples: int = 0

    def __post_init__(self) -> None:
        shape = self.model.shape
        self.mel = MelStream(self.model.log_mel, shape.hop, shape.n_fft)
        width = self.model.state_width
        self.decoder = Decoder(
            blank=self.model.blank,
            state=(np.zeros((2, 1, width), np.float32), np.zeros((2, 1, width), np.float32)),
        )
        self.caches = {
            name: np.zeros(dims, np.int64 if name.endswith("_len") else np.float32)
            for name, dims in self.model.cache_shapes.items()
        }

    def feed(self, samples: Floats) -> str:
        """Append audio; step every chunk it completes; return the new text."""
        text, _ = self.feed_timed(samples)
        return text

    def feed_timed(self, samples: Floats, *, count_audio: bool = True) -> tuple[str, list[Segment]]:
        """Append audio; return ``(text, word_segments)`` for completed chunks."""
        if count_audio:
            self.audio_samples += len(samples)
        self.mel.push(samples)
        shape = self.model.shape
        timed: list[tuple[int, float, float]] = []
        while self.next_frame + shape.chunk <= self.mel.count:
            timed += self._step_timed()
            self.next_frame += shape.chunk
            self.mel.release(self.next_frame - shape.pre_cache)
        tokens = [tok for tok, _, _ in timed]
        self.heard = tagged_language(self.model.pieces, tokens) or self.heard
        max_t = self.audio_samples / RATE
        words = timed_tokens_to_words(self.model.pieces, timed, max_t)
        return detokenize(self.model.pieces, tokens), words

    def finish(self) -> str:
        text, _ = self.finish_timed()
        return text

    def finish_timed(self) -> tuple[str, list[Segment]]:
        return self.feed_timed(np.zeros(int(FLUSH_S * RATE), np.float32), count_audio=False)

    def _step(self) -> list[int]:
        return [tok for tok, _, _ in self._step_timed()]

    def _step_timed(self) -> list[tuple[int, float, float]]:
        shape = self.model.shape
        x = self.mel.frames(
            self.next_frame - shape.pre_cache, self.next_frame + shape.chunk, shape.features
        )[None]
        outputs = self.model.encoder.run(
            None,
            {
                "audio_signal": x,
                "length": np.array([x.shape[-1]], np.int64),
                **self.caches,
            },
        )
        encoded, lengths = outputs[0], outputs[1]
        # The next caches come out in the order the caches go in.
        for name, value in zip(self.model.cache_shapes, outputs[2:], strict=True):
            self.caches[name] = value
        n_frames = int(lengths[0])
        frames = encoded[:, :, :n_frames]
        if self.prompt is not None:
            if self.model.prompt is None:
                raise AssertionError("Invariant failed: self.model.prompt is not None")
            (frames,) = self.model.prompt.run(
                ["outputs"], {"encoder_outputs": frames, "prompt": self.prompt}
            )
        step_start = self.next_frame * shape.hop / RATE
        step_dur = shape.chunk * shape.hop / RATE
        dt = step_dur / max(n_frames, 1)
        return [
            (tok, step_start + t * dt, step_start + (t + 1) * dt)
            for tok, t in self.decoder.decode_timed(frames[0], self.model.joint_step)
        ]


def _append_to(texts: list[str]) -> Callable[[str], Awaitable[None]]:
    async def append(text: str) -> None:
        texts.append(text)

    return append


def _default_model_dir() -> str:
    env = os.environ.get("MODEL_DIR")
    if env:
        return env
    return str(Path.home() / ".cache" / "myna" / "models" / "nemotron-en-rc6")


class NemotronAdapter:
    """Nemotron cache-aware streaming ONNX behind ``SttService``."""

    def __init__(
        self,
        model_dir: str | None = None,
        *,
        streaming: bool = True,
        encoder_threads: int = ENCODER_THREADS,
    ) -> None:
        """``streaming=False`` decodes exactly the same way and holds every
        commit back for one final at the end: the batch emission mode, for
        clients and benchmarks that compare the two."""
        self._model_dir = Path(model_dir or _default_model_dir())
        self._streaming = streaming
        self._encoder_threads = encoder_threads
        self._model: _Model | None = None
        self._model_lock = asyncio.Lock()

    @property
    def streaming(self) -> bool:
        return self._streaming

    @property
    def candidate(self) -> Candidate:
        return Candidate(
            model=self._model_dir.name,
            engine="onnxruntime-cpu",
            streaming_strategy="native-transducer",
        )

    def capabilities(self) -> Capabilities:
        prompts = self._model.prompts if self._model else {}
        languages = tuple(c for c in MULTILINGUAL if prompt_index(prompts, c) is not None) or (
            "en",
        )
        return Capabilities(
            models=(self.candidate.model,),
            languages=languages,
            input_formats=(FORMAT,),
            punctuation=True,
            translation=False,
            streaming=self._streaming,
            timestamps=True,
            runtime={
                **runtime_versions(("onnxruntime", "onnxruntime")),
                "execution_provider": "CPUExecutionProvider",
            },
        )

    async def _load_model(self) -> _Model:
        async with self._model_lock:
            if self._model is None:
                self._model = await asyncio.to_thread(
                    _Model, self._model_dir, self._encoder_threads
                )
            return self._model

    async def unload(self) -> None:
        """Release the ONNX sessions (idle unload). Idempotent."""
        async with self._model_lock:
            self._model = None
        gc.collect()

    async def _load_with_heartbeat(self, emit: EventSink) -> _Model:
        load = asyncio.ensure_future(self._load_model())
        await emit(TranscriptionProgress(phase=PHASE_PREPARING))
        while not load.done():
            done, _ = await asyncio.wait({load}, timeout=_LOAD_HEARTBEAT_S)
            if not done:
                await emit(TranscriptionProgress(phase=PHASE_PREPARING))
        model = await load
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
        if fmt.channels != 1 or fmt.sample_width_bytes != 2 or fmt.sample_rate_hz != RATE:
            await emit(
                TranscriptionError(
                    code="unsupported_audio_format",
                    message=(
                        f"need {RATE} Hz mono S16LE, got {fmt.sample_rate_hz} Hz "
                        f"{fmt.channels}ch {8 * fmt.sample_width_bytes}-bit"
                    ),
                )
            )
            return
        try:
            model = await self._load_with_heartbeat(emit)
            stream = Stream(model, prompt=model.prompt_vector(config.language))
            committed: list[str] = []
            all_segments: list[Segment] = []
            held: list[str] = []
            held_words: list[Segment] = []
            granularity = config.timestamp_granularity

            def _make_segments(text: str, words: list[Segment]) -> tuple[Segment, ...]:
                if granularity is None or not words:
                    return ()
                if granularity == "word":
                    return tuple(words)
                stripped = text.strip()
                if not stripped:
                    return ()
                return (Segment(start=words[0].start, end=words[-1].end, text=stripped),)

            async def commit(text: str, words: list[Segment]) -> None:
                if not committed:
                    text = text.lstrip()
                if text:
                    segs = _make_segments(text, words)
                    if segs:
                        all_segments.extend(segs)
                    await emit(
                        TranscriptionFinal(
                            text=text,
                            segments=segs,
                            disposition=Disposition.COMMITTED,
                            segment_index=len(committed),
                        )
                    )
                    committed.append(text)

            async def hold(text: str, words: list[Segment]) -> None:
                held.append(text)
                held_words.extend(words)

            # Batch decodes the same way and holds the text back.
            step = commit if config.streams(self._streaming) else hold
            async for chunk in audio:
                samples = np.frombuffer(chunk.data, "<i2").astype(np.float32) / 32768.0
                text, words = await asyncio.to_thread(stream.feed_timed, samples)
                emit.hear(stream.heard)
                await step(text, words)
            text, words = await asyncio.to_thread(stream.finish_timed)
            emit.hear(stream.heard)
            await step(text, words)
            await commit("".join(held), held_words)
            await emit(TranscriptionDone(text="".join(committed), segments=tuple(all_segments)))
        except Exception as exc:
            await emit(
                TranscriptionError(code="inference_failed", message=f"{type(exc).__name__}: {exc}")
            )
