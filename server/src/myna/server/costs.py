"""What a loaded copy of a pair holds, where someone measured it.

Resident memory of the server process and video memory from ``nvidia-smi``,
chug, 2026-12-04 (``tools/engine-probe`` in the design notes); large Whisper
video memory from each model's ``model.yaml``. A pair not listed has no cost,
so it is never refused on one: a guess is worse than letting it load.
"""

from __future__ import annotations

from myna.server.lifecycle import MemoryCost

GB = 1024**3


def _cost(ram: float = 0.0, vram: float = 0.0) -> MemoryCost:
    return MemoryCost(ram=int(ram * GB), vram=int(vram * GB))


def pair_cost(adapter: str, model: str, engine: str) -> MemoryCost | None:
    """``model`` is the adapter's own id (``whisper-base``, ``parakeet-fp32``);
    a snap's is its component's name, ``whisper-model-base``."""
    if adapter == "whisper":
        model = model.replace("whisper-model-", "whisper-", 1)
        return {
            ("whisper-base", "cpu"): _cost(ram=0.45),
            ("whisper-base", "gpu"): _cost(ram=0.73, vram=0.32),
            ("whisper-large-v3", "gpu"): _cost(vram=5.3),
            ("whisper-large-v3-turbo", "gpu"): _cost(vram=2.4),
        }.get((model, engine))
    if adapter == "parakeet":
        if engine == "gpu":
            return _cost(ram=1.15, vram=3.46)
        if "int8" in model or "fp32" not in model:
            return _cost(ram=1.5)
    return None
