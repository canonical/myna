"""A (model, engine) pair: what one session asks a server to run.

On the wire it is the plain ``transcription.model`` string: ``base`` names the
snap's own engine, ``base@gpu`` and ``base@cpu`` name one. Engines are a
convention inside that string, so no field is added to either dialect.
"""

from __future__ import annotations

from dataclasses import dataclass

CPU = "cpu"
GPU = "gpu"
ENGINES = (CPU, GPU)
_DEVICES = {CPU: "cpu", GPU: "cuda"}


@dataclass(frozen=True)
class Pair:
    model: str
    engine: str | None = None

    def __str__(self) -> str:
        return self.model if self.engine is None else f"{self.model}@{self.engine}"

    @property
    def device(self) -> str | None:
        """The adapter's device name, ``None`` while the engine is unspecified."""
        return None if self.engine is None else _DEVICES[self.engine]

    def resolved(self, default_engine: str) -> Pair:
        return self if self.engine is not None else Pair(self.model, default_engine)


def parse_pair(text: str) -> Pair:
    """``base@gpu`` -> ``Pair("base", "gpu")``. Only a known engine counts as a
    suffix, so a model id that contains ``@`` stays whole."""
    model, sep, engine = text.rpartition("@")
    if sep and model and engine in ENGINES:
        return Pair(model, engine)
    return Pair(text)
