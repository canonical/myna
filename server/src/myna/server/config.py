"""The persistent settings of one backend, in a packaging-neutral TOML file.

``$XDG_CONFIG_HOME/myna/backends/<id>.toml`` (``<id>`` is ``--provider-id``,
else the adapter's name), or the file ``--config`` names. Every key is
optional and named as its flag is, without the leading dashes (the stream
timing flags spell "seconds", as modelctl does):

    model = "/path/to/model"
    device = "auto"
    streaming = true
    sleep-idle-seconds = 300

A command-line flag overrides the file, which overrides the profile
(``myna.server.profiles``).
"""

from __future__ import annotations

import tomllib
from collections.abc import Mapping
from pathlib import Path
from typing import Any

# key -> (argparse attribute, accepted types)
KEYS: dict[str, tuple[str, tuple[type, ...]]] = {
    "model": ("model", (str,)),
    "npu-model": ("npu_model", (str,)),
    "npu-runtime": ("npu_runtime", (str,)),
    "device": ("device", (str,)),
    "compute-type": ("compute_type", (str,)),
    "streaming": ("streaming", (bool,)),
    "sleep-idle-seconds": ("sleep_idle_seconds", (int, float)),
    "stream-cadence-seconds": ("stream_cadence_s", (int, float)),
    "stream-window-cap-seconds": ("stream_window_cap_s", (int, float)),
    "stream-beam-size": ("stream_beam_size", (int,)),
    "stream-arm-seconds": ("stream_arm_s", (int, float)),
    "stream-silence-cut-seconds": ("stream_silence_cut_s", (int, float)),
    "stream-force-cut-seconds": ("stream_force_cut_s", (int, float)),
    "stream-partial-cadence-seconds": ("stream_partial_cadence_s", (int, float)),
    "stream-partial-tail-seconds": ("stream_partial_tail_s", (int, float)),
    "batch-condition-on-previous-text": ("batch_condition_on_previous_text", (bool,)),
    "batch-vad-filter": ("batch_vad_filter", (bool,)),
    "textnorm": ("funasr_textnorm", (str,)),
}

# The keys a settings page lists: the others (the model, the device and the
# NPU paths) have pages of their own.
SHOWN = tuple(key for key in KEYS if key not in ("model", "device", "npu-model", "npu-runtime"))


class ConfigError(ValueError):
    pass


def default_path(environ: Mapping[str, str], backend_id: str) -> Path | None:
    base = environ.get("XDG_CONFIG_HOME") or (
        str(Path(environ["HOME"]) / ".config") if environ.get("HOME") else None
    )
    return Path(base) / "myna" / "backends" / f"{backend_id}.toml" if base else None


def load(path: Path) -> dict[str, Any]:
    """The file's settings by argparse attribute name."""
    try:
        data = tomllib.loads(path.read_text(encoding="utf-8"))
    except tomllib.TOMLDecodeError as exc:
        raise ConfigError(f"{path}: {exc}") from exc
    unknown = sorted(set(data) - set(KEYS))
    if unknown:
        raise ConfigError(f"{path}: unknown key(s) {', '.join(unknown)}")
    out: dict[str, Any] = {}
    for key, value in data.items():
        attr, types = KEYS[key]
        if (isinstance(value, bool) and bool not in types) or not isinstance(value, types):
            raise ConfigError(f"{path}: {key} must be {' or '.join(t.__name__ for t in types)}")
        out[attr] = value
    return out
