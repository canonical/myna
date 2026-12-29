# SPDX-License-Identifier: AGPL-3.0-only
# Copyright (C) 2026 Canonical Ltd.
#
# The greedy TDT decode loop, vocabulary handling and detokenisation below are
# ported from Murmure <https://github.com/Kieirra/murmure> (src-tauri
# engine.rs), Copyright (C) 2025-2026 Kieirra, licensed under the GNU Affero
# General Public License version 3. Modified by Canonical Ltd. in 2026: ported
# from Rust to numpy/onnxruntime and adapted to Myna's session contract; see
# the git history for the changes. The rest of this file is Canonical's and is
# offered under AGPL-3.0-or-later; the file as a whole is AGPL-3.0-only.
"""Parakeet TDT 0.6B v3 adapter — int8 ONNX via onnxruntime, no torch (008 US3).

The CPU-tier transducer arm of the streaming investigation: a fraction of the
full NeMo snap's size (SC-005), decode cheap enough that chunked commit is
essentially free. The greedy TDT decode loop is a numpy/onnxruntime port of
murmure's ``engine.rs`` (itself a port of NVIDIA's reference decoder):
preprocess (nemo128 mel) → encode → per-frame ``decode_step`` with the
duration-head skip. A session's keywords bias that loop (``keyword_bias``,
``_ParakeetOnnx._decode_sequence``); a session without them decodes exactly as
before.

Emission is **chunked commit** (murmure ``audio/chunking.rs`` semantics, ported
as ``streaming.strategies.SilenceCut``): speech accumulates until a pause cuts
it past the arm point (15 s arm / 500 ms silence cut / 60 s force cut with 1 s
overlap), each finalized chunk is decoded *once* and committed wholesale.
Chunk-final decode means no re-decode strategy buys anything for *committed*
text, and decode-once keeps streaming WER at batch parity (fixed-head's 008
control result). Committed text is therefore only as prompt as the arm: at the
shipped 15 s, measured live 2026-08-28, the first word reaches the screen 17.7 s
into a 28 s utterance. So the loop also re-decodes the uncommitted window on
``stream_partial_cadence_s`` and emits it as **unstable** display text (0 to
show nothing between cuts, the pre-2026-08-28 behaviour). Being
display-only it cannot move committed WER — measured identical — and it takes
time-to-first-word from 17.7 s to about 1 s at the shipped 0.5 s cadence (see
``PARTIAL_CADENCE_S`` for what that costs). All emission invariants
(I1-I7) are enforced by the shared ``streaming.loop``.

Requires the ``parakeet`` extra: ``uv sync --extra parakeet``. Weights are
murmure's ``parakeet-tdt-0.6b-v3-int8`` bundle, staged by
``dev/parakeet/fetch_parakeet_onnx.py`` (pinned + sha256-verified) into the XDG cache;
``--model`` points at a local directory instead (snap model component).

On an NVIDIA GPU (``device="cuda"``, the snap's nvidia-gpu engine) the same
decode runs on a fp32 graph exported from NVIDIA's own checkpoint by
``dev/parakeet/export_parakeet_onnx.py``. Measured 2026-09-16 on an RTX 4080
Laptop GPU over the 82-clip balanced corpus: the fp32 graph transcribes exactly
as NeMo's PyTorch model does (0.00% WER between them) at 2.6x the int8 CPU
engine's speed, and 7x on a 60 s window. No fp16: the naive conversion
measured slower on fresh window lengths and less accurate on long ones.

The collapse this adapter was chosen to avoid is not avoided, and is not what
it was thought to be. Murmure's re-quantized int8 encoder was picked over
istupakov's because istupakov's collapses (blank output mid-audio)
non-monotonically on some inputs, read at the time as quantization failing to
absorb utterance-global CMVN shifting with window length (2026-07-29
discriminator runs). Re-measured 2026-08-28 over 486 sliding windows: murmure's
collapses on **11.5%** of them and istupakov's on 9.1%, so murmure's was never
the safe one — it was probed on windows that happened to work. Quantization is
not the mechanism either; see ``_COLLAPSE_WORDS_PER_SECOND`` for the evidence
and for the retry that recovers most of it.
"""

from __future__ import annotations

import asyncio
import atexit
import functools
import logging
import os
import re
import threading
from collections.abc import AsyncIterator, Callable
from dataclasses import dataclass
from pathlib import Path
from typing import Any, Literal, cast

import numpy as np
from numpy.typing import NDArray

from myna.core import (
    PHASE_PREPARING,
    PHASE_READY,
    WARNING_GPU_UNAVAILABLE,
    WARNING_MEMORY_PRESSURE,
    WARNING_UNSUPPORTED_LANGUAGE,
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
from myna.core.finish import FINISHING, FinishSignal
from myna.core.language import LanguageReport
from myna.core.session import COMMIT_EARLY
from myna.core.zones import zone as _zone
from myna.server.lifecycle import GPU_UNAVAILABLE_MESSAGE, MemoryPressureMonitor, sample_majflt
from myna.testbed.adapter import Candidate, runtime_versions
from myna.testbed.keyword_acoustic import tdt_log_likelihood
from myna.testbed.keyword_bias import (
    _SPECIAL,
    ROOT,
    KeywordBias,
    _fold,
    _segments,
    keyword_bias,
    near_misses,
    sounds_like,
)
from myna.testbed.language_guard import (
    Detect,
    GuardRest,
    LanguageGuard,
    notice,
    whisper_detector,
)
from myna.testbed.language_probe import LanguageProbe
from myna.testbed.streaming.coverage import (
    LOUD_GAP_S,
    RETRY_PADS,
    UNTRANSCRIBED_GAP_S,
    has_speech,
    speech_lost_error,
    speech_partly_lost,
    untranscribed_gap,
)
from myna.testbed.streaming.loop import MIN_DECODE_S
from myna.testbed.streaming.strategies import (
    SC_ARM_S,
    SC_FORCE_CUT_S,
    SC_SILENCE_CUT_S,
    Hypothesis,
    Word,
)

_log = logging.getLogger(__name__)


PARAKEET_RATE = 16_000
PARAKEET_FORMAT = AudioFormat(sample_rate_hz=PARAKEET_RATE, channels=1, sample_width_bytes=2)

# The int8 encoder: murmure's staging of Olicorne's SmoothQuant export.
INT8_ENCODER_FILE = "encoder-model.int8.onnx"

# Float export for the GPU engine, made from NVIDIA's .nemo checkpoint by
# dev/parakeet/export_parakeet_onnx.py: NeMo's exporter output as is. A dir
# carries one precision, so the decoder_joint file present decides which.
FP32_ENCODER_FILE = "encoder-model.onnx"
FP32_JOINT_FILE = "decoder_joint-model.onnx"
INT8_JOINT_FILE = "decoder_joint-model.int8.onnx"

Device = Literal["cpu", "cuda"]


@dataclass(frozen=True)
class ModelFiles:
    precision: Literal["int8", "fp32"]
    encoder: str
    decoder_joint: str


def model_files(model_dir: str) -> ModelFiles:
    """The encoder and decoder_joint a model dir carries, by precision."""
    present = [
        joint
        for joint in (INT8_JOINT_FILE, FP32_JOINT_FILE)
        if os.path.exists(os.path.join(model_dir, joint))
    ]
    if len(present) != 1:
        raise FileNotFoundError(
            f"{model_dir} must carry exactly one decoder_joint, found {present or 'none'}"
        )
    joint = os.path.join(model_dir, present[0])
    if present[0] == INT8_JOINT_FILE:
        files = ModelFiles("int8", os.path.join(model_dir, INT8_ENCODER_FILE), joint)
    else:
        files = ModelFiles("fp32", os.path.join(model_dir, FP32_ENCODER_FILE), joint)
    if not os.path.exists(files.encoder):
        raise FileNotFoundError(
            f"{model_dir} carries {present[0]} but no {os.path.basename(files.encoder)}"
        )
    return files


# HEURISTIC because every decode window has a new length, and EXHAUSTIVE
# re-benchmarks the convolutions for each one (measured no faster on repeat
# lengths either). The arena keeps ORT's default power-of-two growth: sized
# exactly (kSameAsRequested), each new window length took a block no other
# length could reuse, and streaming's growing windows ran a 12 GB card out of
# memory 26 s into a session (+9.1 GB over 69 windows; power-of-two held at
# +294 MB over 159).
CUDA_PROVIDER = ("CUDAExecutionProvider", {"cudnn_conv_algo_search": "HEURISTIC"})


# cuDNN plans each convolution again for every input length it has not seen,
# and a window is a new length every time: the same 5 s window took 23.5 ms
# repeated and 51 ms with a fresh length on an RTX 3050. Padding the features
# up to a whole second runs 20 distinct shapes for the first 20 s, and
# 33 ms. The encoder is given the true length, so the padding is masked.
CUDA_BUCKET_FRAMES = 100


def bucketed_features(features: NDArray[np.float32]) -> NDArray[np.float32]:
    """``features`` ([1, mels, frames]) zero-padded to a whole bucket."""
    frames = features.shape[-1]
    padded = -(-frames // CUDA_BUCKET_FRAMES) * CUDA_BUCKET_FRAMES
    if padded == frames:
        return features
    out = np.zeros((*features.shape[:-1], padded), dtype=features.dtype)
    out[..., :frames] = features
    return out


def encoder_run_options(ort: Any, device: Device) -> Any:
    """Run options for the encoder: on CUDA, hand the arena's free regions back
    after every run.

    Every decode window is a new length, and the arena keeps whatever the
    largest mix of them needed: 400 windows of 1-65 s took an fp32 encoder
    from 3.4 GB to 6.7 GB and still climbing, and a streaming benchmark ran a
    12 GB card out of memory. Shrinking after each encoder run held 4.6 GB at
    no measured cost. Not the joint: it runs once per frame, and freeing its
    small, fixed-size buffers every step doubled decode time.
    """
    if device != "cuda":
        return None
    options = ort.RunOptions()
    options.add_run_config_entry("memory.enable_memory_arena_shrinkage", "gpu:0")
    return options


def _on_cuda(session: object) -> bool:
    providers = session.get_providers()  # type: ignore[attr-defined]
    return bool(providers) and providers[0] == "CUDAExecutionProvider"


def _require_cuda(session: object, name: str) -> None:
    """Refuse a session ORT left on the CPU beside one it put on CUDA: the two
    would need different devices' decode paths."""
    if not _on_cuda(session):
        providers = session.get_providers()  # type: ignore[attr-defined]
        raise RuntimeError(
            f"parakeet {name}: CUDAExecutionProvider is not active (got {providers}); "
            "check the CUDA runtime libraries and the NVIDIA driver"
        )


# TDT frame duration: 10 ms feature window x 8 encoder subsampling.
FRAME_S = 0.08
_BURST_DETECTOR_THREADS = 4  # the language guard's detector for audio that arrives early
MAX_TOKENS_PER_STEP = 10  # RNNT multi-token-per-frame guard (murmure parity)
# Keywords scored against the audio (`_toward_keywords`): tuned on the
# frozen set's tune half, 2.5 and 3 add false hits on the ordinary slice.
ACOUSTIC_MARGIN_PER_LETTER = 2.0
# For a word that sounds like the keyword (`sounds_like`). On synthetic /'mainə/
# "Myna" heard as "miner" or "mina" scored -1 to -4.9 per letter, a spoken
# "miner" or "minor" -3.4 to -9: past 4 the second kind starts to win.
SOUND_MARGIN_PER_LETTER = 4.0
_SPELLINGS = 6
_EDGES = re.compile(r"(\s*\W*?)(\w.*\w|\w)?(\W*)", re.DOTALL)


def _letters(text: str) -> str:
    return "".join(ch for ch in text if ch.isalpha())


# Set for a decode that only feeds the unstable display: it skips scoring
# keywords against the audio, which only matters for committed text and
# costs joint calls on every partial.
# The shared pads, then a wide one: on 19 collapsed 6 s windows of one clip,
# 0.2 s of pad recovered 9, 0.3 s 13 and 2 s 17 (chug, 2026-12-04).
_RETRY_PADS = (*RETRY_PADS, 2.0)

# A window that opens or ends in the middle of speech decodes to nothing about
# a third of the time (measured 2026-12-05 on the fixture and on LibriSpeech:
# 22 of 82 windows with speech at the first frame, 21 of 77 at the last; 2 of
# 28 and 3 of 33 when the edge is quiet, 0 of 13 when both are; a window opened
# on the clip's own leading silence never collapsed at any of 67 lengths from
# 12 to 28 s). int8 and fp32 collapse alike, whatever ORT's optimisation level,
# thread count or run: the same audio always decodes the same, so the state of
# the server or the engine that ran before it is not a factor. The encoder
# lands in a flat state (frame norms ~0.4-0.5, never the 0.9+ of a healthy
# window) and the joint reads blank at every frame; the nudges are a lottery
# per window (0.2 s on both ends recovered 56% of the collapsed set, the whole
# ladder ~90%). Cutting the window at its quietest point puts a quiet edge on
# both halves, which recovered 19 of 20 of the collapsed windows without any
# pad, so it is the ladder's last rung. 4 s is two halves of 2 s, the least
# that holds a few words.
_SPLIT_MIN_S = 2.0
# Where there is no halving (a window under 4 s) or it fails, the window is
# decoded with its edges trimmed by each of these, both ends: 6 of the 6
# 4 s windows the ladder and the cut left empty came back at 0.2 s or more,
# for the cost of the edge syllable.
_TRIMS = (0.2, 0.4)
_SPLIT_DEPTH = 2
# What a window's retries may decode, as a multiple of its length. The cut's
# halves climb the ladder too, so a window of singing, which no rung reads,
# cost up to 18 times its length. Of the 603 windows of speech that climbed it
# (LibriSpeech dev-clean, 5.4 h in chapters and 1940 random 3-16 s windows),
# every one that was recovered was by 7.9 times; 4 raised the word error rate
# from 2.5% to 3.1% (2026-12-17).
_RETRY_BUDGET = 8.0
_CUT_FRAME = 800  # 50 ms
_CUT_HOP = 160

_DISPLAY_ONLY = threading.local()

# The signal of the utterance a display decode belongs to, on the decode thread.
_FINISHING = threading.local()
# The probabilities of the tokens a decode on this thread chose, when a
# session is listening to them (see LanguageGuard.review).
_CHOSEN = threading.local()
# Where the first encoder run on this thread leaves its frames, when a session
# is scoring them (see LanguageProbe); the first 32 s of them are kept.
_FRAMES = threading.local()
_FRAMES_KEPT = 400


_Encoded = tuple[NDArray[np.float32], NDArray[np.int64]]


class _Abandoned(Exception):
    """A display decode given up on because the utterance's audio has ended."""


# Parakeet TDT 0.6B v3 is multilingual across 25 European languages,
# auto-detected (no language input to the ONNX graph).
LANGUAGES = (
    "bg",
    "cs",
    "da",
    "de",
    "el",
    "en",
    "es",
    "et",
    "fi",
    "fr",
    "hr",
    "hu",
    "it",
    "lt",
    "lv",
    "mt",
    "nl",
    "pl",
    "pt",
    "ro",
    "ru",
    "sk",
    "sl",
    "sv",
    "uk",
)
_LANGUAGE_SET = frozenset(LANGUAGES)

_LOAD_HEARTBEAT_SECONDS = 2.0
_PROGRESS_INTERVAL_SECONDS = 1.0

# Parakeet TDT v3 returns near-empty output for particular window lengths: the
# joint emits blank at every frame with a +5 to +10 logit margin, on audio the
# same window half a second longer transcribes correctly. Measured 2026-08-28
# over 486 sliding windows (3-16 s) of the real corpus: 11.5% of decodes
# collapse. It is NOT the quantisation the module docstring blames for
# istupakov's failures — the 2.4 GB fp32 encoder collapses at 11.9%, on
# different windows — nor the TDT duration head, which capping does not fix;
# the encoder output for shared audio diverges (frame cosine 0.55) while the
# mel features agree (0.997). sherpa-onnx's export of the same weights
# collapses at 5.3%, so roughly half of ours is the port's to lose.
#
# Until that is understood, a plausibility check and one retry with the window
# nudged recovers 77% of collapses. Padding *every* decode is the wrong trade
# — always-on 0.2 s padding halves the collapse rate but costs 1.6 pp of WER
# on the healthy 88% (2.60% -> 4.20% batch, and 0.5 s padding costs 6.4 pp),
# which is why this fires only on a decode that already came back implausibly
# short for the audio it was given.
_COLLAPSE_WORDS_PER_SECOND = 0.5  # 5x below conversational speech (~2.5 w/s)
_COLLAPSE_RETRY_PAD_S = 0.2

# The collapse is not always total: the joint can go blank over part of a
# window and transcribe the rest, which the words-per-second check above sails
# straight past. Measured 2026-09-17 over 153 regions (15.5/18.9 s) of the
# long-form and no-gaps stress clips: 8.5% left a stretch of loud audio with no
# token at all, up to 17 s of one 18.9 s region, and shifting the region start
# by 20 ms was enough to trigger or clear it (109.22 s: 89 tokens, 109.24 s:
# 39). Region starts already sit on the 10 ms mel hop, so quantising them
# further buys nothing - the encoder is unstable in the window itself, and the
# defence is to notice (streaming.coverage) and re-decode. Nudging by a pad is
# a lottery per window (0.2 s recovered 11 of 13, 0.3 s recovered the two it
# lost and lost one of its own), so the ladder tries both and keeps whichever
# leaves the least untranscribed speech.

# Batch decodes are windowed too: one pass over a whole 5 minute session peaked
# at 3.9 GB RSS, and a toggle session has no length cap. An utterance up to the
# arm point still decodes whole; past it the first pause cuts, and the force cut
# bounds a pause-free stretch.
#
# The force cut is therefore also the peak-RSS bound, and it is the *only* dial
# that moves it. Measured 2026-09-18 on the int8 CPU export (VmHWM over the
# single largest encoder input, model load ~1.31 GB on top): 15 s +64 MB,
# 30 s +147, 40 s +196, 45 s +362, 50 s +394, 60 s +463, 65 s +499. Neither the
# number of distinct window lengths nor the retry ladder is worth measuring
# against that: 30 extra distinct lengths below the peak cost 2.7 MB in total,
# and a full ladder on the largest region costs 15 MB. Both arms pay the same
# ~463 MB once a region reaches 60 s, whichever cut got them there.
# (evidence/a5-rss/results.md in the audio review.)
BATCH_ARM_S = 30.0
STREAM_OVERLAP_S = 1.0  # murmure CHUNK_FORCED_OVERLAP_SECS
# The cuts of a session that asks to commit early (captions): any gap between
# words past 3 s, and 5 s at most where none is heard, as under music.
# Measured 2026-12-17 on 24 chapters of LibriSpeech dev-clean, from the end of a
# word to its commit, median and longest: 1.8 and 4.8 s, where a dictation's
# cuts (15, 0.3 and 60 s) take 8.4 and 30.5 s; 3.6% of the words differ from a
# decode of the whole, against 1.2%. 8 s at most: 2.1 and 7.7 s, 2.3%.
EARLY_ARM_S = 3.0
EARLY_SILENCE_CUT_S = 0.2
EARLY_FORCE_CUT_S = 5.0
BATCH_FORCE_CUT_S = SC_FORCE_CUT_S
BATCH_WINDOW_CAP_S = BATCH_FORCE_CUT_S + 5.0

# Unstable-partial dials. Was 0.5 s (reads as continuous without the preedit
# region thrashing) until perf T04 (2026-08-29) mapped display quality
# against measured encoder cost (T03's StreamingTelemetry) across the
# (cadence, tail) grid: at 0.5 s the encoder ran 56.5-82.6% duty cycle
# depending on how much the speaker paused, and on pause-free audio it could
# not sustain real time at all (91.2 s wall for 60 s of audio). Every cadence
# tested left `head_loss_rate` at 0.00 (the display never loses its head,
# unlike tail-capping — see below) and time-to-first-unstable scales
# ~linearly with cadence, so 2.0 s was then chosen as the cheapest cadence that
# stayed comfortably real-time on the pause-free case (30.7% duty, no
# backlog) while keeping first-word latency at ~2.1 s — still ~8x faster
# than the 17.7 s pre-partial-tick baseline.
#
# The tail cap is off by default (0 = decode the whole uncommitted window).
# T04 measured it as a *worse* lever than cadence for the same duty-cycle
# savings: at every cadence tested, capping the tail bought further cost
# reduction only by making 29-94% of unstable updates structurally drop the
# display's head (not just revise it — see [`_chunked_partial`], which
# carries the evidence for why the obvious middle ground does not work).
#
# Neither dial is what keeps the session in real time: a cadence low enough
# for one machine is too low for a slower one, and both are user-settable.
# `streaming.loop.PARTIAL_BUDGET` is the actual bound - it spaces ticks by
# what the last one measured, so the cadence sets how *fast* the display can
# refresh and the budget sets how *much* refreshing may cost.
#
# Back to 0.5 s on 2026-12-22, now that the budget keeps it in real time: a
# word is shown a median 0.3 s after it is said instead of 1.0 s, for 1.5 CPU
# cores instead of 0.6 (two LibriSpeech passages on a 7950X3D). On a Ryzen AI
# 7 350 a 220 s dictation kept a 0.53 s median between drafts.
PARTIAL_CADENCE_S = 0.5
PARTIAL_TAIL_S = 0.0

# Murmure's DECODE_SPACE_RE: strip the leading space and spaces before
# punctuation, keep word-boundary spaces. Tokens carry ▁→space already.
_DECODE_SPACE_RE = re.compile(r"\A\s|\s\B|(\s)\b")


def _detokenize(tokens: list[str]) -> str:
    text = "".join(tokens)
    return _DECODE_SPACE_RE.sub(lambda m: " " if m.group(1) else "", text)


def _load_vocab(model_dir: str) -> tuple[list[str], int]:
    """vocab.txt lines are ``token id``; ▁ becomes a literal space (murmure
    load_vocab parity). Returns (vocab by id, blank id)."""
    vocab: list[str] = []
    blank_idx = -1
    with open(os.path.join(model_dir, "vocab.txt"), encoding="utf-8") as fh:
        for line in fh:
            parts = line.rstrip("\n").split(" ")
            if len(parts) < 2:
                continue
            piece, idx = parts[0], int(parts[1])
            while len(vocab) <= idx:
                vocab.append("")
            vocab[idx] = piece.replace("▁", " ")
            if piece == "<blk>":
                blank_idx = idx
    if blank_idx < 0:
        raise ValueError("vocab.txt has no <blk> token")
    return vocab, blank_idx


def _tokens_to_words(tokens: list[str], timestamps: list[float]) -> list[Word]:
    """Group subword tokens into words (a token starting with a space begins a
    new word), keeping each word's natural leading space so committed chunks
    concatenate verbatim (I2). Times are relative to the decoded region."""
    words: list[Word] = []
    for i, (token, start) in enumerate(zip(tokens, timestamps, strict=True)):
        end = timestamps[i + 1] if i + 1 < len(timestamps) else start + FRAME_S
        if token.startswith(" ") or not words:
            words.append(Word(text=token, start=start, end=end))
        else:
            words[-1] = Word(text=words[-1].text + token, start=words[-1].start, end=end)
    return words


def _probability(logits: NDArray[np.float32], token: int) -> float:
    """``token``'s softmax probability over ``logits``."""
    exp = np.exp(logits - logits.max())
    return float(exp[token] / exp.sum())


def _encoder_threads() -> int:
    """Intra-op threads for the encoder.

    Re-measured 2026-08-29 (perf T08) on the reference Ryzen AI 7 350 (4 Zen 5
    cores at 5.09 GHz + 4 Zen 5c cores at 3.51 GHz, SMT2, 16 logical CPUs): the
    encoder scales almost linearly through 4 threads pinned one-per-physical
    fast-core (2.94x at 12.46 s of audio, 2.35-2.70x at 2-5 s windows), then
    genuinely goes backwards past 4 on the *same four cores* via SMT (6 or 8
    threads sharing those 4 cores' execution units) - both slower (+15-20%
    wall time) and costlier in joules per utterance than stopping at 4. That
    part of the old comment's mechanism holds up. What does not hold up is the
    "half the visible CPUs" arithmetic: it produces 4 on this box only because
    16 // 2 happens to clear the cap, not because halving models SMT contention
    in general. Crossing into the 4 slower Zen 5c cores (2026-08-28's untested
    "8 threads, 1.26x" figure) was not re-verified: doing so requires pinning
    across two CPU frequencies, which the measurement guard hard-refuses
    because that placement is exactly the source of its own documented 1.45x
    variance risk.

    ``sched_getaffinity`` rather than ``cpu_count`` so a taskset or a cgroup
    cpuset is respected; halved and capped at four so a machine with more
    visible CPUs (via SMT or a larger cpuset) does not walk back into the
    regression measured above, and floored at one so a single-CPU affinity
    mask still gets a working thread count.
    """
    return max(1, min(4, len(os.sched_getaffinity(0)) // 2))


# The decoder_joint outputs the loop reads. NeMo's export also emits
# prednet_lengths, which it never needs.
_JOINT_OUTPUTS = ["outputs", "output_states_1", "output_states_2"]
_ONE_TARGET = np.array([1], dtype=np.int32)


@dataclass
class _JointBuffers:
    """Per-utterance reusable IOBinding state for decoder_joint (T09). See
    `_ParakeetOnnx._joint_buffers`."""

    # onnxruntime.IOBinding, left untyped to avoid an import here; None on CUDA
    io: object | None
    encoder_step: NDArray[np.float32]  # (1, 1024, 1), written in place per step
    target: NDArray[np.int32]  # (1, 1) int32, written in place per step
    # (2,1,640) each: current committed state
    state_in: tuple[NDArray[np.float32], NDArray[np.float32]]
    # (2,1,640) each: scratch for the new state
    state_out: tuple[NDArray[np.float32], NDArray[np.float32]]
    logits: NDArray[np.float32]  # (vocab+durations,), a view into the reused output buffer


class _Unbiased:
    """The decode's matcher for a session without keywords: keeps the
    model's choice, and no match ever starts."""

    def rerank(
        self, state: int, logits: NDArray[np.float32], token: int, *, rival: bool = False
    ) -> int:
        return token

    def advance(self, state: int, token: int) -> tuple[int, bool]:
        return ROOT, False

    def complete(self, state: int) -> bool:
        return False


_UNBIASED = _Unbiased()


@dataclass
class _Rewind:
    """Where `_decode_sequence` resumes when a match comes to nothing: the
    loop state just before its first token. ``own`` when the model chose
    that token itself."""

    t: int
    emitted_at_frame: int
    prev_token: int
    state: int
    n_tokens: int
    decoder_state: tuple[NDArray[np.float32], NDArray[np.float32]]
    own: bool = False


class _RetryBudget:
    """The seconds of audio one window's retries may still decode."""

    def __init__(self, seconds: float) -> None:
        self._left = seconds

    def take(self, seconds: float) -> bool:
        """Spend ``seconds``, if they are there."""
        if seconds > self._left:
            return False
        self._left -= seconds
        return True


class _ParakeetOnnx:
    """The three ONNX sessions + greedy TDT decode (murmure engine.rs port)."""

    def __init__(
        self, model_dir: str, *, device: Device = "cpu", encoder_threads: int | None = None
    ) -> None:
        files = model_files(model_dir)
        if device == "cuda" and files.precision == "int8":
            # The int8 graphs are CPU kernels (dynamic quantisation): CUDA
            # would run a few nodes and copy around the rest.
            raise ValueError(f"{model_dir} is an int8 export; the cuda device needs fp32")

        import onnxruntime as ort

        cpu = ["CPUExecutionProvider"]
        # CPU stays in the list for the shape arithmetic ORT keeps off the GPU.
        providers = [CUDA_PROVIDER, *cpu] if device == "cuda" else cpu

        def opts(intra: int) -> ort.SessionOptions:
            o = ort.SessionOptions()
            o.log_severity_level = 3
            o.graph_optimization_level = ort.GraphOptimizationLevel.ORT_ENABLE_ALL
            o.intra_op_num_threads = intra
            o.inter_op_num_threads = 1
            return o

        # Sizing the three pools separately is worth ~2x on short windows and
        # 45 threads (measured 2026-08-28: 45 -> 3 added threads, and a 2 s
        # window from 112 ms to 55 ms). Left to itself ORT gives every session
        # a pool the width of the machine, so three sessions oversubscribe it
        # threefold and then fight. The preprocessor and the decoder_joint run
        # tensors far too small to divide: the joint's is one frame, and the
        # greedy loop calls it once per encoder frame — ~94 times for a 15 s
        # window — so its thread barriers were most of the cost of running it.
        # Threads are also not free at rest here: each one takes a glibc
        # malloc arena, which is where the RSS growth over a long session came
        # from (see myna.server.lifecycle on trimming them back).
        #
        # The preprocessor stays on the CPU on either device: on the GPU it
        # measured no faster, and the encoder takes its features either way.
        self._preprocessor = ort.InferenceSession(
            os.path.join(model_dir, "nemo128.onnx"), opts(1), providers=cpu
        )
        encoder_opts = opts(encoder_threads or _encoder_threads())
        ort_profile = (
            os.environ.get("MYNA_PROFILE_DIR") if os.environ.get("MYNA_ORT_PROFILE") else None
        )
        if ort_profile:
            # The profiler run (.kb/profiling.md): ORT's own trace of the encoder, kernels included.
            encoder_opts.enable_profiling = True
            encoder_opts.profile_file_prefix = os.path.join(ort_profile, "ort-encoder")
        _log.info("parakeet encoder: %s on %s", files.precision, device)
        try:
            self._encoder = ort.InferenceSession(files.encoder, encoder_opts, providers=providers)
        except Exception:
            # A provider that loads can still fail to start: CUDA 13 has no
            # kernels for a Pascal GPU, and cublasCreate throws (#56). A
            # broken export fails here again, and raises.
            if device != "cuda":
                raise
            _log.exception("parakeet: the CUDA provider failed to start")
            self._encoder = ort.InferenceSession(files.encoder, encoder_opts, providers=cpu)
        # ORT drops to the CPU with only a log line when the CUDA provider
        # cannot load: no libcuda.so.1 in the snap, a driver older than CUDA 13,
        # a kernel module that did not build. The session it built is a
        # working CPU one, so serve on it, slower, and say so each session,
        # rather than fail every utterance (#49).
        if ort_profile:
            atexit.register(self._encoder.end_profiling)
        self.gpu_unavailable = device == "cuda" and not _on_cuda(self._encoder)
        if self.gpu_unavailable:
            _log.warning("parakeet: the CUDA provider did not load; serving on the CPU")
            device, providers = "cpu", cpu
        self.device: Device = device
        self._files, self._encoder_opts, self._joint_opts = files, encoder_opts, opts(1)
        self._device_lock = threading.Lock()
        self._decoder_joint = ort.InferenceSession(
            files.decoder_joint, self._joint_opts, providers=providers
        )
        if device == "cuda":
            _require_cuda(self._decoder_joint, "decoder_joint")
        self._encoder_run_options = encoder_run_options(ort, device)
        self._vocab, self._blank_idx = _load_vocab(model_dir)
        self._bias: tuple[tuple[str, ...], KeywordBias | None] | None = None
        self._pieces: dict[str, int] | None = None
        # Logits are vocab + TDT duration bins; the duration slice is the tail.
        self._vocab_size = len(self._vocab)
        # Static for this model (batch=1, one target, one encoder frame per
        # call) - read once rather than hardcoded so a different joint export
        # can't silently mismatch it. See _JointBuffers / _joint_buffers.
        self._joint_out_width = int(self._decoder_joint.get_outputs()[0].shape[-1])
        # T10: model-load time is exactly the "startup" the SPEC wants for the
        # cgroup-limit prediction -- this is the point a 794 MB encoder is
        # about to become resident, so it's the earliest place a too-small
        # limit is known. See myna.server.lifecycle.MemoryPressureMonitor.
        self.pressure_monitor = MemoryPressureMonitor()

    def _joint_buffers(self) -> _JointBuffers:
        """Fresh IOBinding + pre-allocated buffers for one `_decode_sequence`
        call.

        Per-call cost was attributed to session dispatch (dict construction,
        fresh numpy allocation for every input and output, a non-contiguous
        reshape+astype copy of the encoder frame) stacked on top of real
        kernel time. Building these
        buffers once per utterance and reusing them for every one of its
        ~71 steps removes the per-step allocation; the kernel time itself
        (DynamicQuantizeMatMul/DynamicQuantizeLSTM) is untouched and turned
        out to be most of the 323 us, not the small remainder this buys back.

        Built fresh per utterance rather than cached on `self` so two
        `_decode_sequence` calls in flight at once (concurrent sessions on
        one server process share one `_ParakeetOnnx`) get independent memory,
        exactly as safe as the plain `session.run()` calls this replaces -
        setup cost is 13.6 us/utterance, 0.19 us amortized per step, so
        rebuilding it every call is free next to what it buys.
        """
        encoder_step = np.zeros((1, 1024, 1), dtype=np.float32)
        target = np.zeros((1, 1), dtype=np.int32)
        target_length = np.array([1], dtype=np.int32)  # constant: one target
        state_in = (
            np.zeros((2, 1, 640), dtype=np.float32),
            np.zeros((2, 1, 640), dtype=np.float32),
        )
        state_out = (
            np.zeros((2, 1, 640), dtype=np.float32),
            np.zeros((2, 1, 640), dtype=np.float32),
        )
        out = np.zeros((1, 1, 1, self._joint_out_width), dtype=np.float32)
        buffers = _JointBuffers(
            io=None,
            encoder_step=encoder_step,
            target=target,
            state_in=state_in,
            state_out=state_out,
            logits=out.reshape(-1),
        )
        if self.device == "cuda":
            # A CUDA session copies a bound host buffer to the device once, at
            # bind time, so the in-place writes each step makes never reach it
            # and the decode comes back empty. `_decode_step` runs it unbound.
            return buffers

        import onnxruntime as ort

        io = self._decoder_joint.io_binding()
        io.bind_ortvalue_input("encoder_outputs", ort.OrtValue.ortvalue_from_numpy(encoder_step))
        io.bind_ortvalue_input("targets", ort.OrtValue.ortvalue_from_numpy(target))
        io.bind_ortvalue_input("target_length", ort.OrtValue.ortvalue_from_numpy(target_length))
        io.bind_ortvalue_input("input_states_1", ort.OrtValue.ortvalue_from_numpy(state_in[0]))
        io.bind_ortvalue_input("input_states_2", ort.OrtValue.ortvalue_from_numpy(state_in[1]))
        io.bind_ortvalue_output("outputs", ort.OrtValue.ortvalue_from_numpy(out))
        io.bind_ortvalue_output("output_states_1", ort.OrtValue.ortvalue_from_numpy(state_out[0]))
        io.bind_ortvalue_output("output_states_2", ort.OrtValue.ortvalue_from_numpy(state_out[1]))
        buffers.io = io
        return buffers

    def _decode_step(
        self,
        buffers: _JointBuffers,
        prev_token: int,
        encoder_step: NDArray[np.float32],  # [1024]
    ) -> NDArray[np.float32]:
        """One decoder_joint call via `buffers` (T09: was a fresh dict, fresh
        output allocation and a reshape+astype copy per call; see
        `_joint_buffers`). The returned array is a view into `buffers`'
        reused output - valid only until the next `_decode_step` call on the
        same buffers, which is exactly how `_decode_sequence` consumes it
        (argmax, then either adopt or discard `buffers.state_out` before
        looping). `buffers.state_in` is a separate buffer from
        `state_out` and is never touched by ORT, so "discard" is simply "do
        not copy" - no ping-pong swap needed for the blank-token branch.
        """
        buffers.encoder_step[0, :, 0] = encoder_step
        buffers.target[0, 0] = prev_token
        with _zone("joint"):
            if buffers.io is not None:
                self._decoder_joint.run_with_iobinding(buffers.io)
                return buffers.logits
            logits, state_1, state_2 = self._decoder_joint.run(
                _JOINT_OUTPUTS,
                {
                    "encoder_outputs": buffers.encoder_step,
                    "targets": buffers.target,
                    "target_length": _ONE_TARGET,
                    "input_states_1": buffers.state_in[0],
                    "input_states_2": buffers.state_in[1],
                },
            )
        buffers.logits[...] = logits.reshape(-1)
        buffers.state_out[0][...] = state_1
        buffers.state_out[1][...] = state_2
        return buffers.logits

    def keyword_bias(self, keywords: tuple[str, ...]) -> KeywordBias | None:
        """The automaton for ``keywords`` over this model's vocab, rebuilt
        only when they change."""
        if self._bias is None or self._bias[0] != keywords:
            self._bias = keywords, keyword_bias(keywords, self._vocab, self._blank_idx)
        return self._bias[1]

    def _decode_sequence(
        self,
        encodings: NDArray[np.float32],
        encodings_len: int,
        *,
        bias: KeywordBias | None = None,
        acoustic: bool = True,
    ) -> tuple[list[str], list[float]]:
        """Greedy TDT decode (murmure decode_sequence_greedy): argmax vocab
        token; on non-blank update the decoder state; the duration head skips
        t forward; a blank (or MAX_TOKENS_PER_STEP at one frame) advances 1.

        ``bias`` re-ranks every non-blank choice. Greedy decoding cannot take
        a token back, so a boosted match stays provisional until its keyword
        completes. If it breaks first, or the audio ends inside it, the decode
        rewinds to the first boosted token and takes the model's own choice
        there: a wrong guess costs the joint calls since, not the transcript.
        A match the model started itself rewinds too, once, to try the best
        other keyword piece there against its unboosted choice: a lone " M"
        loses "Myna" when the next frame goes "ina", where " My" goes on to
        "na". The duration head is read as it comes: it is a separate head, not
        conditioned on the token chosen. Each emitted token's probability
        before the bonus is kept for ``bias.correct``, which the result passes
        through. Without ``bias`` no match ever starts, so nothing rewinds.
        """
        matcher: KeywordBias | _Unbiased = bias or _UNBIASED
        buffers = self._joint_buffers()
        tokens: list[str] = []
        ids: list[int] = []
        timestamps: list[float] = []
        confidences: list[float] = []
        t = 0
        emitted_at_frame = 0
        prev_token = self._blank_idx
        state = ROOT
        rewind: _Rewind | None = None
        unbiased = rival = False
        with _zone("decode_sequence"):
            while t < encodings_len or rewind is not None:
                broken = t >= encodings_len
                if not broken:
                    logits = self._decode_step(buffers, prev_token, encodings[t])
                    vocab_logits = logits[: self._vocab_size]
                    dur_logits = logits[self._vocab_size :]
                    token = int(np.argmax(vocab_logits))
                    fresh = False
                    if token != self._blank_idx and not unbiased:
                        chosen = matcher.rerank(state, vocab_logits, token, rival=rival)
                        starts = (
                            chosen == token
                            and not rival
                            and state == ROOT
                            and matcher.advance(state, token)[1]
                        )
                        if (chosen != token or starts) and rewind is None:
                            rewind = _Rewind(
                                t,
                                emitted_at_frame,
                                prev_token,
                                state,
                                len(tokens),
                                (buffers.state_in[0].copy(), buffers.state_in[1].copy()),
                                own=starts,
                            )
                            fresh = True
                        token = chosen
                    unbiased = rival = False
                    if token != self._blank_idx:
                        after, extended = matcher.advance(state, token)
                        broken = rewind is not None and not (extended or fresh)
                        if not broken:
                            state = after
                            if matcher.complete(state):
                                rewind = None
                            buffers.state_in[0][...] = buffers.state_out[0]
                            buffers.state_in[1][...] = buffers.state_out[1]
                            prev_token = token
                            tokens.append(self._vocab[token])
                            ids.append(token)
                            timestamps.append(t * FRAME_S)
                            if bias is not None:
                                confidences.append(_probability(vocab_logits, token))
                            chosen_sink = getattr(_CHOSEN, "sink", None)
                            if chosen_sink is not None:
                                chosen_sink.append(_probability(vocab_logits, token))
                            emitted_at_frame += 1
                    if not broken:
                        duration = int(np.argmax(dur_logits)) if len(dur_logits) else 0
                        if duration > 0:
                            t += duration
                            emitted_at_frame = 0
                        elif token == self._blank_idx or emitted_at_frame == MAX_TOKENS_PER_STEP:
                            t += 1
                            emitted_at_frame = 0
                if broken:
                    if rewind is None:
                        raise AssertionError("Invariant failed: rewind is not None")
                    t, emitted_at_frame = rewind.t, rewind.emitted_at_frame
                    prev_token, state = rewind.prev_token, rewind.state
                    del tokens[rewind.n_tokens :], timestamps[rewind.n_tokens :]
                    del ids[rewind.n_tokens :]
                    del confidences[rewind.n_tokens :]
                    buffers.state_in[0][...] = rewind.decoder_state[0]
                    buffers.state_in[1][...] = rewind.decoder_state[1]
                    rival, unbiased = rewind.own, not rewind.own
                    rewind = None
        if bias is None:
            return tokens, timestamps
        if acoustic and not getattr(_DISPLAY_ONLY, "on", False):
            tokens, timestamps, confidences = self._toward_keywords(
                encodings, ids, tokens, timestamps, confidences, bias
            )
        return bias.correct(tokens, timestamps, confidences)

    def _toward_keywords(
        self,
        encodings: NDArray[np.float32],
        ids: list[int],
        tokens: list[str],
        timestamps: list[float],
        confidences: list[float],
        bias: KeywordBias,
    ) -> tuple[list[str], list[float], list[float]]:
        """Runs of one to three words rewritten to a keyword the audio nearly
        supports: the keyword's TDT likelihood over the run's frames within
        `ACOUSTIC_MARGIN_PER_LETTER` nats per letter of the run's own. A
        loose spelling filter picks the candidates, since each costs a joint
        call: one word within ~40% edits of the keyword, or words that spell
        it split. A run already holding a keyword is never touched. Measured
        (.kb/model-evaluation.md): holdout recall 73.8 -> 85.4%, WER
        3.72 -> 3.18 over the bias and `correct` alone."""
        keywords = bias.keywords
        if not keywords or not tokens:
            return tokens, timestamps, confidences
        frames = [round(t / FRAME_S) for t in timestamps]
        starts = [i for i, token in enumerate(tokens) if i == 0 or token.startswith(" ")]
        words = list(zip(starts, [*starts[1:], len(tokens)], strict=True))
        states: dict[int, tuple[NDArray[np.float32], NDArray[np.float32]]] = {}
        own: dict[tuple[int, int], float] = {}
        found: list[tuple[float, int, int, str]] = []
        texts = ["".join(tokens[a:b]) for a, b in words]
        for w0, w1, keyword in near_misses(texts, keywords):
            first, end = words[w0][0], words[w1 - 1][1]
            fold = _fold(_letters(keyword))
            a = min(frames[first - 1] + 1, frames[first]) if first else 0
            b = (frames[end] if end < len(tokens) else len(encodings)) - 1
            b = max(b, frames[end - 1], a)
            window = np.ascontiguousarray(encodings[a : b + 1].T[None])
            context = ids[first - 1] if first else self._blank_idx
            if first not in states:
                states[first] = self._decoder_state(
                    [self._blank_idx, *ids[: first - 1]] if first else []
                )
            state = states[first]
            if (first, end) not in own:
                run = ids[first:end]
                own[(first, end)] = self._tdt_score(window, context, run, state)
            score = max(
                self._tdt_score(window, context, list(seq), state)
                for form in {" " + keyword, " " + keyword[0].upper() + keyword[1:]}
                for seq in self._spellings(form)
            )
            margin = (score - own[(first, end)]) / len(fold)
            alike = sounds_like(texts[w0:w1], keyword)
            if margin > -(SOUND_MARGIN_PER_LETTER if alike else ACOUSTIC_MARGIN_PER_LETTER):
                found.append((margin, first, end, keyword))
        taken = [False] * len(tokens)
        chosen: list[tuple[int, int, str]] = []
        for _, first, end, keyword in sorted(found, reverse=True):
            if any(taken[first:end]):
                continue
            chosen.append((first, end, keyword))
            for x in range(first, end):
                taken[x] = True
        for first, end, keyword in sorted(chosen, reverse=True):
            text = "".join(tokens[first:end])
            match = _EDGES.fullmatch(text)
            if match is None:
                raise AssertionError("Invariant failed: match is not None")
            if keyword.islower() and _letters(text)[:1].isupper():
                keyword = keyword[0].upper() + keyword[1:]
            tokens[first:end] = [match.group(1) + keyword + match.group(3)]
            timestamps[first:end] = [timestamps[first]]
            confidences[first:end] = [1.0]
        return tokens, timestamps, confidences

    def _decoder_state(self, prefix: list[int]) -> tuple[NDArray[np.float32], NDArray[np.float32]]:
        """The prediction network's state after consuming ``prefix``."""
        zero = np.zeros((2, 1, 640), dtype=np.float32)
        if not prefix:
            return zero, zero.copy()
        _, _, state_1, state_2 = self._decoder_joint.run(
            None,
            {
                "encoder_outputs": np.zeros((1, 1024, 1), dtype=np.float32),
                "targets": np.array([prefix], dtype=np.int32),
                "target_length": np.array([len(prefix)], dtype=np.int32),
                "input_states_1": zero,
                "input_states_2": zero.copy(),
            },
        )
        return state_1, state_2

    def _tdt_score(
        self,
        window: NDArray[np.float32],
        context: int,
        labels: list[int],
        state: tuple[NDArray[np.float32], NDArray[np.float32]],
    ) -> float:
        """TDT log-likelihood of ``labels`` over ``window`` [1, 1024, frames],
        after ``context``: one joint call for the whole grid."""
        targets = [context, *labels]
        logits = self._decoder_joint.run(
            None,
            {
                "encoder_outputs": window,
                "targets": np.array([targets], dtype=np.int32),
                "target_length": np.array([len(targets)], dtype=np.int32),
                "input_states_1": state[0],
                "input_states_2": state[1],
            },
        )[0]
        return tdt_log_likelihood(logits[0], labels, self._vocab_size, self._blank_idx)

    def _spellings(self, word: str) -> list[tuple[int, ...]]:
        """Up to `_SPELLINGS` tokenisations of ``word`` in this model's
        vocabulary, fewest tokens first."""
        if self._pieces is None:
            self._pieces = {}
            for token_id, piece in enumerate(self._vocab):
                if piece and token_id != self._blank_idx and not _SPECIAL.fullmatch(piece):
                    self._pieces.setdefault(piece, token_id)
        by_start: dict[int, list[tuple[int, int]]] = {}
        for i, j, token in _segments(word, self._pieces):
            by_start.setdefault(i, []).append((j, token))
        found: set[tuple[int, ...]] = set()
        stack: list[tuple[int, tuple[int, ...]]] = [(0, ())]
        while stack and len(found) < 50:
            at, seq = stack.pop()
            if at == len(word):
                found.add(seq)
                continue
            for j, token in sorted(by_start.get(at, []), reverse=True):
                stack.append((j, (*seq, token)))
        return sorted(found, key=len)[:_SPELLINGS]

    def transcribe(
        self, samples: NDArray[np.float32], *, bias: KeywordBias | None = None
    ) -> tuple[list[str], list[float]]:
        """float32 mono 16 kHz → (tokens, token timestamps in region seconds).

        A GPU that started can still fail a run: a 4 GB card loads the fp32
        encoder, then runs out of memory on a long dictation's window. Decode
        that window, and every later one, on the CPU; a run that fails there
        too is not the GPU's, and raises.
        """
        on = self.device
        try:
            return self._transcribe(samples, bias)
        except _Abandoned:
            raise
        except Exception:
            if on != "cuda":
                raise
            _log.exception("parakeet: a run failed on the GPU; serving on the CPU")
            self._serve_on_cpu()
            return self._transcribe(samples, bias)

    def _serve_on_cpu(self) -> None:
        """Rebuild the encoder and joint on the CPU, once, however many
        sessions hit the failure; the CUDA sessions go with their memory."""
        import onnxruntime as ort

        with self._device_lock:
            if self.device == "cpu":
                return
            cpu = ["CPUExecutionProvider"]
            self._encoder = ort.InferenceSession(
                self._files.encoder, self._encoder_opts, providers=cpu
            )
            self._decoder_joint = ort.InferenceSession(
                self._files.decoder_joint, self._joint_opts, providers=cpu
            )
            self._encoder_run_options = None
            self.gpu_unavailable = True
            self.device = "cpu"

    def _transcribe(
        self, samples: NDArray[np.float32], bias: KeywordBias | None
    ) -> tuple[list[str], list[float]]:
        with _zone("transcribe"):
            waveforms = samples.reshape(1, -1).astype(np.float32)
            waveforms_lens = np.array([samples.shape[0]], dtype=np.int64)
            with _zone("preprocess"):
                features, features_lens = self._preprocessor.run(
                    ["features", "features_lens"],
                    {"waveforms": waveforms, "waveforms_lens": waveforms_lens},
                )
            with _zone("encode"):
                encoder_out, encoder_lens = self._run_encoder(features, features_lens)
                encoder_out = encoder_out[:, :, : int(encoder_lens[0])]
                frames_sink = getattr(_FRAMES, "sink", None)
                if frames_sink is not None and not frames_sink:
                    frames_sink.append(encoder_out[0, :, :_FRAMES_KEPT].astype(np.float32))
            # [1, 1024, T] → [1, T, 1024]. Forced contiguous (T09): a plain
            # np.transpose is a strided view, so every one of the ~71 per-frame
            # slices `_decode_step` takes below would itself be a non-contiguous
            # copy source; one real copy here makes each of those a cheap
            # contiguous memcpy instead.
            with _zone("transpose"):
                encoder_out = np.ascontiguousarray(np.transpose(encoder_out, (0, 2, 1)))
            return self._decode_sequence(encoder_out[0], int(encoder_lens[0]), bias=bias)

    def _run_encoder(
        self, features: NDArray[np.float32], features_lens: NDArray[np.int64]
    ) -> _Encoded:
        """The encoder run. A display decode of an utterance whose audio has
        ended is terminated mid-run: its text would be replaced by the final
        one, which waits for the decode thread."""
        if self.device == "cuda":
            features = bucketed_features(features)
        feeds = {"audio_signal": features, "length": features_lens}
        outputs = ["outputs", "encoded_lengths"]
        finishing = getattr(_FINISHING, "signal", None)
        if finishing is None or not getattr(_DISPLAY_ONLY, "on", False):
            return cast(_Encoded, self._encoder.run(outputs, feeds, self._encoder_run_options))
        if finishing.is_set():
            raise _Abandoned
        import onnxruntime as ort

        options = encoder_run_options(ort, self.device) or ort.RunOptions()

        def terminate() -> None:
            options.terminate = True

        try:
            with finishing.on_set(terminate):
                return cast(_Encoded, self._encoder.run(outputs, feeds, options))
        except Exception as exc:
            if finishing.is_set():
                raise _Abandoned from exc
            raise

    def _padded(
        self, samples: NDArray[np.float32], pad_s: float, bias: KeywordBias | None = None
    ) -> tuple[list[str], list[float]]:
        """Decode ``samples`` nudged by silence on both ends, in region
        seconds (head+tail recovers 77% of total collapses; head alone 52%,
        tail alone 32%)."""
        pad = np.zeros(int(pad_s * PARAKEET_RATE), dtype=samples.dtype)
        tokens, timestamps = self.transcribe(np.concatenate([pad, samples, pad]), bias=bias)
        # Clamped at both ends: a token the decoder placed in a pad still
        # belongs to the region, and one timed past its end would read as
        # coverage the region never had and outlive a cut in the loop.
        end = len(samples) / PARAKEET_RATE
        return tokens, [min(max(0.0, t - pad_s), end) for t in timestamps]

    def _trimmed(
        self, samples: NDArray[np.float32], trim_s: float, bias: KeywordBias | None = None
    ) -> tuple[list[str], list[float]]:
        """Decode ``samples`` without ``trim_s`` at either end."""
        edge = int(trim_s * PARAKEET_RATE)
        tokens, timestamps = self.transcribe(samples[edge:-edge], bias=bias)
        return tokens, [t + trim_s for t in timestamps]

    def _transcribe_guarded(
        self,
        samples: NDArray[np.float32],
        bias: KeywordBias | None = None,
        splits: int | None = None,
        budget: _RetryBudget | None = None,
    ) -> tuple[list[str], list[float]]:
        """`transcribe`, retried when the result looks collapsed: either too
        few tokens for the whole region, or a long stretch of loud audio with
        no token in it at all (a partial collapse, `_gap`).

        A region holding no speech at all is decoded once: nothing a retry
        could find is in it, and the shipped streaming config re-decodes the
        whole uncommitted window twice a second while the user holds the key
        without speaking.
        """
        tokens, timestamps = self.transcribe(samples, bias=bias)
        if not has_speech(samples):
            return tokens, timestamps
        seconds = len(samples) / PARAKEET_RATE
        if budget is None:
            budget = _RetryBudget(_RETRY_BUDGET * seconds)
        gap = _gap(samples, timestamps)
        if gap >= UNTRANSCRIBED_GAP_S or not tokens:
            best, best_rank = (tokens, timestamps), _rank(samples, tokens, timestamps)
            for pad_s in _RETRY_PADS:
                if not budget.take(seconds + 2 * pad_s):
                    break
                retry = self._padded(samples, pad_s, bias)
                rank = _rank(samples, *retry)
                if rank < best_rank:
                    best, best_rank = retry, rank
                if not _lost(best_rank):
                    break
            splits = _SPLIT_DEPTH if splits is None else splits
            if (
                _lost(best_rank)
                and splits
                and len(samples) >= (2 * _SPLIT_MIN_S * PARAKEET_RATE)
                and budget.take(seconds)
            ):
                halves = self._decode_halves(samples, bias, splits - 1, budget)
                rank = _rank(samples, *halves)
                if rank < best_rank:
                    best, best_rank = halves, rank
            for trim_s in _TRIMS:
                if (
                    not _lost(best_rank)
                    or len(samples) < 4 * trim_s * PARAKEET_RATE
                    or not budget.take(seconds - 2 * trim_s)
                ):
                    break
                retry = self._trimmed(samples, trim_s, bias)
                rank = _rank(samples, *retry)
                if rank < best_rank:
                    best, best_rank = retry, rank
            if _lost(best_rank):
                _log.warning(
                    "parakeet left %.1f s of %.1f s untranscribed after its re-decodes",
                    seconds if best_rank[0] else best_rank[1],
                    seconds,
                )
            return best
        if len(tokens) >= _COLLAPSE_WORDS_PER_SECOND * seconds:
            return tokens, timestamps
        retry_tokens, retry_timestamps = self._padded(samples, _COLLAPSE_RETRY_PAD_S, bias)
        if len(retry_tokens) <= len(tokens):
            return tokens, timestamps
        return retry_tokens, retry_timestamps

    def _decode_halves(
        self,
        samples: NDArray[np.float32],
        bias: KeywordBias | None,
        splits: int,
        budget: _RetryBudget,
    ) -> tuple[list[str], list[float]]:
        """``samples`` cut at the quietest frame of its middle, each half
        decoded on its own: the cut leaves a quiet edge on both."""
        lo, hi = int(len(samples) * 0.3), int(len(samples) * 0.7)
        starts = range(lo, max(lo + 1, hi - _CUT_FRAME), _CUT_HOP)
        energy = [float(np.mean(samples[a : a + _CUT_FRAME] ** 2)) for a in starts]
        cut = starts[int(np.argmin(energy))] + _CUT_FRAME // 2
        head = self._transcribe_guarded(samples[:cut], bias, splits, budget)
        tail = self._transcribe_guarded(samples[cut:], bias, splits, budget)
        shift = cut / PARAKEET_RATE
        return head[0] + tail[0], head[1] + [t + shift for t in tail[1]]

    def transcribe_words(
        self,
        samples: NDArray[np.float32],
        bias: KeywordBias | None = None,
        *,
        display: bool = False,
        on_lost: Callable[[float], None] | None = None,
        finishing: FinishSignal | None = None,
    ) -> list[Word]:
        """``display`` marks a pass that only feeds what is shown or read for a
        mark, never committed: it is decoded once, without the retry ladder a
        commit gets, which cost up to three more decodes of a window the model
        reads as nothing.

        ``on_lost`` hears the seconds of a region that held speech and came
        back without a word, or with a stretch of loud audio no word covers,
        after the whole retry ladder."""
        _DISPLAY_ONLY.on = display
        _FINISHING.signal = finishing
        try:
            if display:
                tokens, timestamps = self.transcribe(samples, bias=bias)
            else:
                tokens, timestamps = self._transcribe_guarded(samples, bias)
        except _Abandoned:
            return []
        finally:
            _DISPLAY_ONLY.on = False
            _FINISHING.signal = None
        if on_lost is not None:
            gap = _gap(samples, timestamps)
            if gap >= UNTRANSCRIBED_GAP_S:
                on_lost(gap)
            elif not tokens and has_speech(samples):
                on_lost(len(samples) / PARAKEET_RATE)
        return _tokens_to_words(tokens, timestamps)


def _gap(samples: NDArray[np.float32], timestamps: list[float]) -> float:
    """The longest stretch of loud audio no token covers. A second of it
    counts, not two: the head of a window dropped with 1.9 s of loud audio in
    a 3.4 s stretch (speech and a pause) lost ten words below the line."""
    return untranscribed_gap(samples, [(t, t) for t in timestamps], LOUD_GAP_S)


def _rank(
    samples: NDArray[np.float32], tokens: list[str], timestamps: list[float]
) -> tuple[bool, float, int]:
    """How well a decode covers ``samples``, lower being better: no word at
    all, then the longest stretch of loud audio no word covers, then more
    words."""
    return (not tokens, _gap(samples, timestamps), -len(tokens))


def _lost(rank: tuple[bool, float, int]) -> bool:
    """A rank that still leaves speech untranscribed: no word at all in a
    region that held speech, or a long gap."""
    return rank[0] or rank[1] >= UNTRANSCRIBED_GAP_S


def _default_model_dir() -> str:
    """The staged weights (downloads on first use; offline-safe once staged by
    dev/parakeet/fetch_parakeet_onnx.py). The dev/ script is imported by path — it is
    not part of the installed package (snaps ship weights as components and
    always pass ``--model``)."""
    import importlib.util

    fetch = Path(__file__).resolve().parents[4] / "dev" / "parakeet" / "fetch_parakeet_onnx.py"
    spec = importlib.util.spec_from_file_location("fetch_parakeet_onnx", fetch)
    if spec is None or spec.loader is None:
        raise ImportError(f"no loader for {fetch}")
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return str(mod.stage(mod.default_model_dir()))


class ParakeetAdapter:
    """Parakeet TDT behind ``SttService``; chunked-commit streaming."""

    def __init__(
        self,
        model_dir: str | None = None,
        *,
        device: Device = "cpu",
        streaming: bool = False,
        stream_arm_s: float = SC_ARM_S,
        stream_silence_cut_s: float = SC_SILENCE_CUT_S,
        stream_force_cut_s: float = SC_FORCE_CUT_S,
        stream_partial_cadence_s: float = PARTIAL_CADENCE_S,
        stream_partial_tail_s: float = PARTIAL_TAIL_S,
        language_guard_model: str | None = None,
        language_detector: Detect | None = None,
    ) -> None:
        if device not in ("cpu", "cuda"):
            raise ValueError(f"device must be cpu or cuda, got {device!r}")
        self._model_dir = model_dir
        self._device: Device = device
        self._streaming = streaming
        self._stream_arm_s = float(stream_arm_s)
        self._stream_silence_cut_s = float(stream_silence_cut_s)
        self._stream_force_cut_s = float(stream_force_cut_s)
        # 0 disables partials (committed text only, the pre-2026-08-28 shape);
        # 0 tail means the tick decodes the whole uncommitted window.
        self._stream_partial_cadence_s = float(stream_partial_cadence_s)
        self._stream_partial_tail_s = float(stream_partial_tail_s)
        if self._stream_arm_s <= 0:
            raise ValueError("stream_arm_s must be > 0")
        if self._stream_silence_cut_s <= 0:
            raise ValueError("stream_silence_cut_s must be > 0")
        if self._stream_force_cut_s <= STREAM_OVERLAP_S + MIN_DECODE_S:
            raise ValueError(
                f"stream_force_cut_s must be > {STREAM_OVERLAP_S + MIN_DECODE_S:g}: "
                f"each forced cut keeps {STREAM_OVERLAP_S:g} s of overlap and must "
                f"leave at least {MIN_DECODE_S:g} s of new audio to decode"
            )
        if self._stream_partial_cadence_s < 0:
            raise ValueError("stream_partial_cadence_s must be >= 0 (0 disables partials)")
        if self._stream_partial_tail_s < 0:
            raise ValueError("stream_partial_tail_s must be >= 0 (0 = whole window)")
        self._model: _ParakeetOnnx | None = None
        self._model_lock = asyncio.Lock()
        self._guard_model = language_guard_model
        self._detector = language_detector
        self._burst_detector: Detect | None = None
        self._probe: LanguageProbe | None = None
        self._rest = GuardRest()

    async def _new_guard(
        self, config: SessionConfig, emit: EventSink, model_device: str
    ) -> LanguageGuard | None:
        """A listener for one session, when a language detector is configured
        and loads; a detector that does not never stops a dictation. A session
        that says nothing of when it commits is a dictation: its text lands in
        a field, so it gets a notice and no text. Files and captions get the
        marker line."""
        if self._detector is None and self._guard_model:
            try:
                self._detector = await asyncio.to_thread(whisper_detector, self._guard_model)
                self._burst_detector = await asyncio.to_thread(
                    whisper_detector, self._guard_model, _BURST_DETECTOR_THREADS
                )
                self._probe = LanguageProbe.load(self._guard_model, self.candidate.model)
            except Exception:
                logging.getLogger(__name__).exception("language guard unavailable")
                self._guard_model = None
        if self._detector is None:
            return None
        resting = not self._rest.due(config.language)
        if resting and config.streams(self._streaming):
            return None
        # A batch decode's own encoder frames can clear a session of the
        # detector. Not the periodic probe, which always listens, and not the
        # GPU's frames, which the probe was not trained on.
        eligible = (
            self._probe is not None
            and not resting
            and not self._rest.probing(config.language)
            and not config.streams(self._streaming)
            and model_device == "cpu"
        )
        # The detector is held back only from a language whose last scored
        # session the probe cleared, so a speaker the probe does not clear
        # costs what it did before the probe. Every session listens beside the
        # decode otherwise, and one in PROBE_EVERY of the cleared ones does, to
        # log whether the probe and the detector agreed.
        audit = eligible and (
            not self._rest.clearing(config.language) or self._rest.audit_due(config.language)
        )
        gated = eligible and not audit
        silent = config.commit is None

        async def tell(language: str) -> None:
            await emit(
                TranscriptionProgress(
                    warning=notice(language),
                    warning_code=WARNING_UNSUPPORTED_LANGUAGE,
                    warning_args={"language": language},
                )
            )

        return LanguageGuard(
            self._detector,
            burst_detect=self._burst_detector,
            silent=silent,
            deferred=resting or gated,
            probe=self._probe if eligible else None,
            audit=audit,
            on_cleared=lambda: self._rest.cleared(config.language),
            on_scored=lambda cleared: self._rest.scored(config.language, cleared),
            on_flag=tell if silent else None,
            on_heard=lambda inside: self._rest.heard(config.language, inside),
        )

    @property
    def streaming(self) -> bool:
        return self._streaming

    @property
    def candidate(self) -> Candidate:
        label = (
            os.path.basename(self._model_dir.rstrip("/"))
            if self._model_dir
            else "parakeet-tdt-0.6b-v3-int8"
        )
        return Candidate(
            model=label,
            engine=f"onnxruntime-{self._device}",
            streaming_strategy="chunked-commit" if self._streaming else "commit-on-finalize",
        )

    def capabilities(self) -> Capabilities:
        label = self.candidate.model
        return Capabilities(
            models=(label,),
            languages=LANGUAGES,
            input_formats=(PARAKEET_FORMAT,),
            punctuation=True,  # Parakeet v3 emits punctuation + capitalisation
            translation=False,
            streaming=self._streaming,
            # The device asked for until a load says where it actually serves.
            runtime={
                **runtime_versions(("onnxruntime", "onnxruntime")),
                "execution_provider": (
                    "CUDAExecutionProvider"
                    if self._serving_device() == "cuda"
                    else "CPUExecutionProvider"
                ),
            },
            keywords=True,
            timestamps=True,
        )

    def _serving_device(self) -> Device:
        return self._model.device if self._model is not None else self._device

    async def _load_model(self) -> _ParakeetOnnx:
        async with self._model_lock:
            if self._model is None:
                model_dir = (
                    self._model_dir
                    if self._model_dir
                    else await asyncio.to_thread(_default_model_dir)
                )
                model = await asyncio.to_thread(_ParakeetOnnx, model_dir, device=self._device)
                self._model = model
        return self._model

    async def unload(self) -> None:
        """Release the ONNX sessions (idle-unload, T27). Idempotent."""
        import gc

        async with self._model_lock:
            self._model = None
        self._rest.reset()
        if self._guard_model:
            self._detector = None
            self._burst_detector = None
        gc.collect()

    async def _load_model_with_heartbeat(self, emit: EventSink) -> _ParakeetOnnx:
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
        emit: EventSink,
    ) -> None:
        fmt = config.audio_format
        # Audio-push invariant: the client owns capture + conversion; we
        # advertise the accepted format and reject mismatches, never resample.
        if fmt.channels != 1 or fmt.sample_width_bytes != 2 or fmt.sample_rate_hz != PARAKEET_RATE:
            await emit(
                TranscriptionError(
                    code="unsupported_audio_format",
                    message=f"need {PARAKEET_RATE} Hz mono S16LE, got "
                    f"{fmt.sample_rate_hz} Hz {fmt.channels}ch "
                    f"{8 * fmt.sample_width_bytes}-bit",
                )
            )
            return

        try:
            model = await self._load_model_with_heartbeat(emit)
            # T10: re-arm the once-per-session debounce. A fresh session on a
            # persistently undersized machine should still get told, the same
            # way LifecycleService itself re-arms idle-release on a fresh
            # session rather than staying silent forever after the first.
            model.pressure_monitor.begin_session()
            bias = model.keyword_bias(config.keywords)
            # Ready BEFORE pulling audio — the client gates on it.
            if model.gpu_unavailable:
                await emit(
                    TranscriptionProgress(
                        phase=PHASE_READY,
                        warning=GPU_UNAVAILABLE_MESSAGE,
                        warning_code=WARNING_GPU_UNAVAILABLE,
                    )
                )
            else:
                await emit(TranscriptionProgress(phase=PHASE_READY))

            guard = await self._new_guard(config, emit, model.device)
            streams = config.streams(self._streaming)
            if guard is not None:
                # A batch decode asks for the verdict after it, so the two run together.
                audio = guard.watch(audio, settle=streams)

            if streams:
                await self._run_streaming_session(
                    model,
                    audio,
                    emit,
                    guard=guard,
                    bias=bias,
                    timestamp_granularity=config.timestamp_granularity,
                    early=config.commit == COMMIT_EARLY,
                )
                return

            lost: list[float] = []
            chosen: list[float] = []
            frames: list[NDArray[np.float32]] = []
            segments: list[Segment] = []
            text = await self._run_batch_session(
                model,
                audio,
                emit,
                bias=bias,
                lost=lost,
                chosen=chosen if guard is not None and guard.deferred else None,
                frames=frames if guard is not None and guard.wants_frames else None,
                timestamp_granularity=config.timestamp_granularity,
                collected_segments=segments,
            )
            if text is None:
                self._rest.refund(config.language)
                await emit(TranscriptionDone(text=""))
                return
            if guard is not None:
                await guard.review(
                    sum(chosen) / len(chosen) if chosen else None, frames[0] if frames else None
                )
            if guard is not None and await guard.settled():
                if guard.silent:
                    await emit(TranscriptionDone(text=""))
                    return
                text = guard.marker
                lost.clear()
                segments.clear()
            if lost and not text.strip():
                await emit(speech_lost_error())
                return
            if lost:
                await emit(speech_partly_lost(lost))
            # Batch mode is degenerate streaming (I7): one committed final.
            heard = LanguageReport(emit)
            heard.see(text, _LANGUAGE_SET)
            segs = tuple(segments)
            await heard(
                TranscriptionFinal(text=text, segments=segs, disposition=Disposition.COMMITTED)
            )
            await heard(TranscriptionDone(text=text, segments=segs))
        except Exception as exc:
            await emit(
                TranscriptionError(code="inference_failed", message=f"{type(exc).__name__}: {exc}")
            )

    async def _run_batch_session(
        self,
        model: _ParakeetOnnx,
        audio: AsyncIterator[PcmChunk],
        emit: EventSink,
        *,
        bias: KeywordBias | None = None,
        lost: list[float],
        chosen: list[float] | None,
        frames: list[NDArray[np.float32]] | None = None,
        timestamp_granularity: str | None = None,
        collected_segments: list[Segment] | None = None,
    ) -> str | None:
        """The chunked loop with nothing shown between cuts: its commits are
        collected rather than emitted, so the session still ends in one final.
        None when no audio arrived at all."""
        from myna.testbed.streaming.loop import run_streaming_loop
        from myna.testbed.streaming.strategies import SilenceCut

        received = False

        async def tracked() -> AsyncIterator[PcmChunk]:
            nonlocal received
            async for chunk in audio:
                received = True
                yield chunk

        async def progress_only(event: object) -> None:
            if isinstance(event, TranscriptionProgress):
                await emit(event)

        warnings: list[TranscriptionProgress] = []

        def decode(samples: NDArray[np.float32], offset: float) -> Hypothesis:
            majflt_before = sample_majflt()
            _CHOSEN.sink = chosen
            _FRAMES.sink = frames if offset == 0 else None
            try:
                words = model.transcribe_words(samples, bias, on_lost=lost.append)
            finally:
                _CHOSEN.sink = None
                _FRAMES.sink = None
            warning = model.pressure_monitor.observe_decode(majflt_before, sample_majflt())
            if warning is not None:
                warnings.append(
                    TranscriptionProgress(warning=warning, warning_code=WARNING_MEMORY_PRESSURE)
                )
            return Hypothesis(words=[Word(w.text, w.start + offset, w.end + offset) for w in words])

        text = await run_streaming_loop(
            tracked(),
            progress_only,
            decode,
            SilenceCut(
                arm_seconds=BATCH_ARM_S,
                silence_cut_seconds=self._stream_silence_cut_s,
                force_cut_seconds=BATCH_FORCE_CUT_S,
            ),
            cadence_seconds=_PROGRESS_INTERVAL_SECONDS,
            window_cap_seconds=BATCH_WINDOW_CAP_S,
            overlap_seconds=STREAM_OVERLAP_S,
            timestamp_granularity=timestamp_granularity,
            collected_segments=collected_segments,
            decide_seams=True,
        )
        for warning in warnings:
            await emit(warning)
        # Words keep their tokens verbatim; this is the whole-pass spacing.
        return _detokenize([text]) if received else None

    async def _run_streaming_session(
        self,
        model: _ParakeetOnnx,
        audio: AsyncIterator[PcmChunk],
        sink: EventSink,
        *,
        guard: LanguageGuard | None = None,
        bias: KeywordBias | None = None,
        timestamp_granularity: str | None = None,
        early: bool = False,
    ) -> None:
        """Chunked commit (008 US3): SilenceCut watches for pause/force cuts;
        each finalized chunk is decoded once and committed wholesale. Between
        cuts the loop re-decodes the uncommitted window for unstable display
        text, so the screen is not blank until the first cut; it never touches
        the committed transcript. The shared loop enforces I1-I7 and returns
        exactly the concatenation of committed text for the terminal done.

        ``early`` trades accuracy for delay: shorter regions, and each keeps
        the mark it ended on. Deciding that mark by a decode across the cut
        holds a sentence back until the next region."""
        from myna.testbed.streaming.loop import run_streaming_loop
        from myna.testbed.streaming.strategies import SilenceCut

        emit = LanguageReport(sink)
        finishing = FINISHING.get()
        # T10: `decode` runs on run_streaming_loop's dedicated worker thread
        # (not the event loop), so a detected warning can't be `await
        # emit(...)`ed directly from here -- it's handed to the loop via
        # run_coroutine_threadsafe, fire-and-forget (advisory, debounced to
        # once per session; nothing downstream depends on its timing).
        event_loop = asyncio.get_running_loop()
        lost: list[float] = []
        marked: list[None] = []

        async def emit_on_loop(event: TranscriptionProgress) -> None:
            await emit(event)

        def guarded(
            guard: LanguageGuard, samples: NDArray[np.float32], offset: float, display: bool
        ) -> Hypothesis:
            """A language Parakeet cannot follow: a dictation gets no text;
            the rest get one marker for the span, shown as a draft and
            committed once, then nothing."""
            if guard.silent:
                return Hypothesis(words=[])
            if display or not marked:
                if not display:
                    marked.append(None)
                span = len(samples) / PARAKEET_RATE
                return Hypothesis(words=[Word(guard.marker, offset, offset + span)])
            return Hypothesis(words=[])

        def decode(
            samples: NDArray[np.float32], offset: float, *, display: bool = False
        ) -> Hypothesis:
            if guard is not None and guard.language is not None:
                return guarded(guard, samples, offset, display)
            majflt_before = sample_majflt()
            if display and finishing is not None and finishing.is_set():
                return Hypothesis(words=[])
            abandon = {"finishing": finishing} if display and finishing is not None else {}
            words = model.transcribe_words(
                samples, bias, display=display, on_lost=None if display else lost.append, **abandon
            )
            if guard is not None and not display:
                # A starved machine can finish the detector after this decode
                # began: what it heard gates these words too.
                asyncio.run_coroutine_threadsafe(guard.settled(), event_loop).result()
                if guard.language is not None:
                    return guarded(guard, samples, offset, display)
            warning = model.pressure_monitor.observe_decode(majflt_before, sample_majflt())
            if warning is not None:
                progress = TranscriptionProgress(
                    warning=warning, warning_code=WARNING_MEMORY_PRESSURE
                )
                asyncio.run_coroutine_threadsafe(emit_on_loop(progress), event_loop)
            if words and not display:
                window = "".join(w.text for w in words)
                _log.info(
                    "language window of %d characters: %s",
                    len(window),
                    emit.see(window, _LANGUAGE_SET),
                )
            return Hypothesis(words=[Word(w.text, w.start + offset, w.end + offset) for w in words])

        segments: list[Segment] = []
        force_cut_s = self._stream_force_cut_s
        if early:
            force_cut_s = min(force_cut_s, EARLY_FORCE_CUT_S)
        transcript = await run_streaming_loop(
            audio,
            emit,
            decode,
            SilenceCut(
                arm_seconds=min(self._stream_arm_s, EARLY_ARM_S) if early else self._stream_arm_s,
                silence_cut_seconds=min(self._stream_silence_cut_s, EARLY_SILENCE_CUT_S)
                if early
                else self._stream_silence_cut_s,
                force_cut_seconds=force_cut_s,
            ),
            cadence_seconds=_PROGRESS_INTERVAL_SECONDS,  # liveness tick only
            # The force cut is the memory bound (I6) in chunked mode.
            window_cap_seconds=force_cut_s + 5.0,
            overlap_seconds=STREAM_OVERLAP_S,
            partial_cadence_seconds=self._stream_partial_cadence_s or None,
            partial_tail_seconds=self._stream_partial_tail_s or None,
            display_decode=functools.partial(decode, display=True),
            timestamp_granularity=timestamp_granularity,
            collected_segments=segments,
            decide_seams=not early,
        )
        if lost and not transcript.strip():
            await emit(speech_lost_error())
            return
        if lost:
            await emit(speech_partly_lost(lost))
        await emit(TranscriptionDone(text=transcript, segments=tuple(segments)))
