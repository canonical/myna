"""Benchmark configuration and explicit config points."""

from __future__ import annotations

from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

import yaml

from myna.benchmarker._pace import MAX, parse_paces
from myna.benchmarker._schedule import Schedule, parse_schedule

DEFAULT_SWEEP_BUDGET_S = 600.0

BATCH = "batch"
STREAMING = "streaming"
MODES = (BATCH, STREAMING)
# Values that defer the choice do not name a measurement. A config point
# is a row in a comparison table, so it has to be an assignment: whisper's
# ``compute-type: auto`` resolves to each model's own measured compute type
# (myna.server.profiles), which
# is int8 on tiny and float32 on base - so one "auto" row is two different
# arithmetics under one name, and against an explicit int8 row it is a duplicate
# on tiny and an unlabelled float32 on base. Both were measured that way before
# this check existed. The shipped default is still auto; what is refused is
# putting a defer in a results table.
DEFERRED_VALUES = frozenset({"auto", "default"})


@dataclass(frozen=True)
class Variant:
    """One config point: a named settings assignment, and where it applies.

    ``modes`` exists because knobs are not all latency dials. ``compute-type``
    changes batch decoding and streaming alike; ``stream-arm-seconds`` means
    nothing in batch mode and sweeping it there would triple the rows for three
    identical numbers.

    ``engines`` exists because a knob's *values* are engine-specific even when
    its name is not: CTranslate2 takes int8_float32 and float32 on CPU and
    float16, int8_float16 and float32 on CUDA, and rejects the CUDA types on a
    CPU device. Empty means every engine, which is right for a knob like
    ``stream-arm-seconds``.
    """

    label: str
    modes: tuple[str, ...]
    settings: dict[str, str] = field(default_factory=dict)
    engines: tuple[str, ...] = ()


def parse_variants(spec: dict[str, Any], snap: str) -> list[Variant]:
    """Read and validate a target's ``configs:`` list."""
    if "streaming_configs" in spec:
        raise SystemExit(
            f"{snap}: 'streaming_configs' was replaced by 'configs', which names the modes "
            "each entry applies to. Rewrite as:\n"
            "  configs:\n"
            "    - label: arm3s\n"
            "      modes: [streaming]\n"
            "      settings: {stream-arm-seconds: '3'}"
        )
    variants: list[Variant] = []
    seen: set[str] = set()
    for entry in spec.get("configs") or []:
        label = entry.get("label")
        if not label:
            raise SystemExit(f"{snap}: every entry in configs: needs a label")
        if label in seen:
            raise SystemExit(f"{snap}: duplicate config label {label!r}")
        seen.add(label)
        modes = tuple(entry.get("modes") or MODES)
        bad = [m for m in modes if m not in MODES]
        if bad:
            raise SystemExit(f"{snap}/{label}: unknown mode(s) {bad}; expected {list(MODES)}")
        settings = {str(k): str(v) for k, v in (entry.get("settings") or {}).items()}
        if not settings:
            raise SystemExit(f"{snap}/{label}: configs entries need settings to be worth a row")
        if "streaming" in settings:
            raise SystemExit(
                f"{snap}/{label}: 'streaming' is the mode axis, not a setting - "
                "use modes: [batch] / [streaming] instead"
            )
        deferred = sorted(k for k, v in settings.items() if v.strip().lower() in DEFERRED_VALUES)
        if deferred:
            raise SystemExit(
                f"{snap}/{label}: {deferred} is set to a value that defers the choice, so the "
                "row cannot say what ran - it resolves per model and per engine. Name the "
                "setting explicitly (whisper cpu: int8_float32, float32; whisper nvidia-gpu: "
                "float16, int8_float16, float32), one config point each."
            )
        variants.append(
            Variant(
                label=label,
                modes=modes,
                settings=settings,
                engines=tuple(entry.get("engines") or ()),
            )
        )
    return variants


def variants_for(
    variants: list[Variant], mode: str, engine: str | None = None
) -> list[Variant | None]:
    """Config points applying to ``mode`` on ``engine``; ``[None]`` if none.

    A mode no config claims still gets exactly one row, at whatever the snap
    shipped - never zero rows, which would silently drop half the matrix. The
    same holds for an engine whose points are all scoped to another one: a CPU
    machine running a config written for both still measures the CPU engine at
    its shipped precision rather than dropping the target.

    ``engine`` of None means "not known yet" and does not filter, which is what
    a plan for a target whose engine is decided on the machine has to do.
    """
    applicable = [
        v
        for v in variants
        if mode in v.modes and (not v.engines or engine is None or engine in v.engines)
    ]
    return list(applicable) if applicable else [None]


@dataclass
class SweepConfig:
    path: Path
    root: Path
    manifest: Path
    out: Path
    cold_clip: str | None
    warm_clip_ids: list[str]
    budget: float
    targets: list[dict[str, Any]]
    schedule: Schedule = field(default_factory=Schedule)
    paces: tuple[str, ...] = (MAX,)
    send_keywords: bool = False


def load_config(
    config_path: Path,
    *,
    only: list[str] | None,
    out_override: str | None,
    budget_override: float | None,
    manifest_override: str | None = None,
) -> SweepConfig:
    if not config_path.exists():
        raise SystemExit(
            f"config not found: {config_path}\n"
            "Create bench.yaml or pass --config path/to/bench.yaml (see bench.yaml.example)."
        )
    cfg = yaml.safe_load(config_path.read_text(encoding="utf-8")) or {}
    # Relative paths are resolved against the config, not the process's cwd:
    # the same file then works from any directory, which is what lets one
    # config serve both an in-tree run and a tester's copied artefacts.
    root = (config_path.parent / cfg.get("root", ".")).resolve()
    targets = cfg.get("targets") or []
    if only:
        targets = [t for t in targets if t.get("snap") in set(only)]
    if not targets:
        raise SystemExit("no targets selected")
    schedule = parse_schedule(cfg, Schedule(), config_path.name)
    paces = parse_paces(cfg, (MAX,), config_path.name)
    for spec in targets:
        # Refused here, before anything installs, rather than when the sweep
        # reaches the target.
        parse_schedule(spec, schedule, str(spec.get("snap", "(unnamed)")))
        parse_paces(spec, paces, str(spec.get("snap", "(unnamed)")))
    return SweepConfig(
        path=config_path,
        root=root,
        manifest=(
            Path(manifest_override)
            if manifest_override
            else root / cfg.get("manifest", "corpus/manifest.json")
        ).resolve(),
        out=(
            Path(out_override) if out_override else (root / cfg.get("out", "results.jsonl"))
        ).resolve(),
        cold_clip=cfg.get("cold_clip"),
        warm_clip_ids=list(cfg.get("clips") or []),
        budget=budget_override or cfg.get("sweep_budget_seconds") or DEFAULT_SWEEP_BUDGET_S,
        targets=targets,
        schedule=schedule,
        paces=paces,
        send_keywords=bool(cfg.get("send_keywords", False)),
    )


# ---------------------------------------------------------------------------
# `plan`: the matrix, without installing anything
# ---------------------------------------------------------------------------


def warm_audio_seconds(cfg: SweepConfig) -> float | None:
    """Audio in one warm pass, from manifest durations; None if unreadable."""
    from myna.testbed.corpus import load_manifest

    try:
        clips = load_manifest(cfg.manifest)
    except (OSError, ValueError, KeyError, TypeError):
        return None
    if cfg.warm_clip_ids:
        wanted = set(cfg.warm_clip_ids)
        return sum(c.duration_seconds for c in clips if c.id in wanted)
    return sum(c.duration_seconds for c in clips if c.id != cfg.cold_clip)
