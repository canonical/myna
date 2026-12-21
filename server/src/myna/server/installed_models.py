"""Where `myna-models` put the weights a provider serves.

The search path is ``$MYNA_MODELS`` (colon-separated) when set, else
``$XDG_DATA_HOME/myna/models`` and ``myna/models`` under each of
``$XDG_DATA_DIRS``, the order `myna-models install` writes and a packaging's
``PREFIX/share`` is read. A model is the directory named after its registry
artifact id.
"""

from __future__ import annotations

from collections.abc import Mapping
from pathlib import Path

# The artifact an adapter serves when neither a flag nor the config names one.
DEFAULTS = {
    "whisper": "model-tiny-ct2",
    "parakeet": "model-parakeet-int8",
    "nemotron": "model-nemotron-en",
    "indicconformer": "model-indicconformer-hi",
    "funasr": "model-sensevoice-onnx",
}


def search_dirs(environ: Mapping[str, str]) -> list[Path]:
    if override := environ.get("MYNA_MODELS"):
        return [Path(d) for d in override.split(":") if d]
    data_home = environ.get("XDG_DATA_HOME") or (
        str(Path(environ["HOME"]) / ".local" / "share") if environ.get("HOME") else ""
    )
    system = environ.get("XDG_DATA_DIRS") or "/usr/local/share:/usr/share"
    return [Path(d) / "myna" / "models" for d in [data_home, *system.split(":")] if d]


def _candidates(adapter: str, model: str) -> list[str]:
    if adapter == "whisper":
        return [f"model-{model}-ct2", f"model-{model}", model]
    return [f"model-{model}", model]


def resolve(adapter: str, model: str | None, environ: Mapping[str, str]) -> str | None:
    """The installed directory for ``model`` (an id) or the adapter's default
    (``None``); anything else, a path included, comes back unchanged."""
    if model is None:
        default = DEFAULTS.get(adapter)
        names = [default] if default else []
    elif "/" in model or Path(model).exists():
        return model
    else:
        names = _candidates(adapter, model)
    for root in search_dirs(environ):
        for name in names:
            if (root / name).is_dir():
                return str(root / name)
    return model
