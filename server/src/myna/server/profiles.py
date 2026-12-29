"""What each backend runs with unless told otherwise.

One declarative place for the defaults every packaging used to carry in its own
launcher: whether a family streams, when it unloads, the chunking knobs, and
Whisper's decode policy per model. ``resolve_args`` (cli.py) layers a command
line flag over the config file over these.

The numbers are measured ones; where they come from is in
``server/.kb/backend-facts.md`` and ``server/.kb/model-evaluation.md``.
"""

from __future__ import annotations

import re
from dataclasses import dataclass, field, replace

CUDA = "cuda"
CPU = "cpu"

_MODEL_PREFIX = re.compile(r"^(?:whisper-model-|faster-whisper-|whisper-|model-)")
_MODEL_SUFFIX = re.compile(r"-ct2$")


def model_id(name: str) -> str:
    """The bare id of a model named by its directory, component or adapter id:
    ``model-large-v3-turbo``, ``whisper-model-base`` and ``base`` all name one."""
    return _MODEL_SUFFIX.sub("", _MODEL_PREFIX.sub("", name.rstrip("/").rsplit("/", 1)[-1]))


@dataclass(frozen=True)
class DecodePolicy:
    """A Whisper model's decode settings. The large weights loop when each batch
    window is conditioned on the previous one (80.6% WER on the 5 min long-form
    clip, 2.1% once off with the VAD filter on): their policy turns it off."""

    cpu_compute_type: str = "default"
    batch_condition_on_previous_text: bool = True
    batch_vad_filter: bool = False


# Compute types are runtime policy over float16 packaged weights, measured on
# corpus/english/manifest-balanced.json.
# - tiny: int8 6.33% -> 6.21% WER, RTF 0.047 -> 0.030 (2026-08-26). Free.
# - base: int8 costs 4.53% -> 5.03% WER for 1.37x, so float32 stays; small:
#   same, re-measure before changing.
# - large-v3 (RTX 4080 Laptop, 2026-10-01): streaming fp16 2.57% WER @ 5.8x,
#   5.3G VRAM, int8_float16 2.46% @ 6.5x, 3.6G; batch int8 costs long audio
#   accuracy (6.5% vs 2.0%), so float16.
# - large-v3-turbo: fp16 2.61% @ 12x, 2.4G; int8_float16 2.54% @ 14x, 1.4G, a
#   small edge pending a repeated run with confidence intervals.
# The large models' batch policy is bench-verified (2026-10-01, through the
# packaged snap): with default conditioning they loop (large-v3 571.8% WER on
# one 15 s clip, turbo 80.6% on the 5 min clip); policy off plus VAD gives
# 2.0-2.6% pooled and 1.4-2.0% long-form. Rationale: batch_decode_options in
# myna/testbed/whisper.py.
_LARGE = DecodePolicy("float16", batch_condition_on_previous_text=False, batch_vad_filter=True)

WHISPER_MODELS: dict[str, DecodePolicy] = {
    "tiny": DecodePolicy("int8"),
    "base": DecodePolicy("float32"),
    "small": DecodePolicy("float32"),
    "large-v3": _LARGE,
    "large-v3-turbo": _LARGE,
}
WHISPER_CUDA_COMPUTE_TYPE = "float16"


@dataclass(frozen=True)
class Profile:
    streaming: bool = False
    # Seconds idle before the weights unload, per device where it differs; 0 is
    # never: the weights then unload only when RAM runs low (--memory-floor-mb).
    # A GPU keeps a timer: the floor reads RAM, and video memory is shared with
    # games and other GPU users.
    idle_seconds: float = 0.0
    idle_seconds_by_device: dict[str, float] = field(default_factory=lambda: {CUDA: 300.0})
    # SilenceCut chunked commit (parakeet, indicconformer, funasr).
    stream_arm_s: float | None = None
    stream_silence_cut_s: float | None = None
    stream_force_cut_s: float | None = None
    stream_partial_cadence_s: float | None = None
    stream_partial_tail_s: float | None = None
    textnorm: str | None = None
    # --device auto: the oldest CUDA driver the family runs on, and whether
    # the GPU also serves a CPU copy as <model>@cpu.
    cuda_min_version: tuple[int, int] | None = None
    also_cpu_on_cuda: bool = False

    def idle_for(self, device: str) -> float:
        return self.idle_seconds_by_device.get(device, self.idle_seconds)


def _chunked(cadence: float) -> Profile:
    """SilenceCut chunked commit with the 15 / 0.5 / 60 s knobs."""
    return Profile(
        streaming=True,
        stream_arm_s=15.0,
        stream_silence_cut_s=0.5,
        stream_force_cut_s=60.0,
        stream_partial_cadence_s=cadence,
    )


PROFILES: dict[str, Profile] = {
    "whisper": Profile(
        idle_seconds_by_device={CUDA: 600.0},
        cuda_min_version=(12, 0),
        also_cpu_on_cuda=True,
    ),
    "parakeet": replace(
        _chunked(0.5),
        stream_partial_tail_s=0.0,
        cuda_min_version=(13, 0),
        also_cpu_on_cuda=True,
    ),
    "funasr": replace(_chunked(0.5), textnorm="withitn"),
    "indicconformer": _chunked(2.0),
    "nemotron": Profile(streaming=True),
    "amd-npu": Profile(),
    # The NPU's encoder window is 20 s (myna.testbed.qualcomm_npu). It keeps an
    # idle timer: it loads in a few seconds, and an NPU error, which a suspend
    # with the model loaded might bring, stops the engine until the next boot.
    "qualcomm-npu": replace(
        _chunked(0.5),
        idle_seconds=300.0,
        stream_arm_s=10.0,
        stream_force_cut_s=18.0,
        stream_partial_tail_s=0.0,
    ),
    "fake": Profile(),
}


def profile(adapter: str) -> Profile:
    return PROFILES.get(adapter, Profile())


def whisper_policy(model: str | None) -> DecodePolicy:
    """The policy of a Whisper model by id, directory or adapter id; the
    server's own defaults for one it has no measurement of."""
    return WHISPER_MODELS.get(model_id(model or "tiny"), DecodePolicy())
