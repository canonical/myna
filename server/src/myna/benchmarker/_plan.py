"""Read-only benchmark matrix planning."""

from __future__ import annotations

import argparse
from pathlib import Path

from myna.benchmarker._pace import MAX, REALTIME, paced_label, paces_for
from myna.benchmarker._schedule import Schedule
from myna.benchmarker._snap_artifacts import EngineInfo, TargetUnavailable
from myna.benchmarker._snap_target import SnapTarget
from myna.benchmarker._sweep_config import (
    BATCH,
    MODES,
    load_config,
    variants_for,
    warm_audio_seconds,
)


def cmd_plan(args: argparse.Namespace) -> None:
    """Print the rows this config would produce. No root, no install.

    Everything here is read off the source tree, so it is a prediction, not a
    reading: which engine wins is decided by hardware detection on the machine
    at run time, and ``list-models`` is the authority on weights. For a target
    given as an artefact list there is nothing to read, and the plan says so
    rather than guessing.
    """
    cfg = load_config(
        Path(args.config),
        only=args.only,
        out_override=args.out,
        budget_override=args.budget,
        manifest_override=args.manifest,
    )
    print(f"config={cfg.path}  manifest={cfg.manifest.name}  out={cfg.out}")
    print(f"warm-sweep budget: {cfg.budget:.0f}s per pass over the clips")
    if cfg.cold_clip:
        print(f"cold clip: {cfg.cold_clip}")
    print()

    # A realtime pass lasts at least as long as the audio it plays, so it is
    # priced from the manifest's durations when the corpus is there to read.
    audio = warm_audio_seconds(cfg)
    total = 0
    realtime_seconds = 0.0
    realtime_cells = 0
    # Exactly one engine per target actually runs, so the wall-clock estimate
    # counts each target's largest engine rather than the sum over all of them.
    # A machine with an NVIDIA card would otherwise be quoted double the sweep
    # it is about to start, which is the number someone plans a day around.
    will_run = 0
    # Each cell spends up to one budget per repeat, and repeats are per target.
    will_run_seconds = 0.0
    # Two kinds of finding, kept apart because only one is the config's fault.
    # A snap that is not packed yet is a state of the tree - `run` skips that
    # target and carries on - while a config naming a key no engine declares is
    # a mistake that will take a cell down mid-sweep. Only the latter fails.
    unavailable: list[str] = []
    problems: list[str] = []
    from myna.benchmarker.machine import collect as collect_machine

    machine = collect_machine()
    for spec in cfg.targets:
        snap = spec.get("snap", "(unnamed)")
        try:
            target = SnapTarget(spec, cfg.root, args.label_suffix, cfg.schedule, cfg.paces)
            target.check_machine(machine)
        except TargetUnavailable as exc:
            # Collected, not fatal: a plan that stops at the first unpacked snap
            # hides every target after it, which is the half you needed to see.
            unavailable.append(str(exc))  # TargetUnavailable already names the snap
            print(f"  {snap:20} SKIPPED - {exc}")
            continue
        variants = target.variants
        print(f"  {snap:20} cli={target.cli}  socket={target.socket}")
        print(f"  {'':20} files={[Path(f).name for f in target.files]}")
        schedule = target.schedule
        if schedule != Schedule():
            print(
                f"  {'':20} {schedule.repeats} repeat(s), {schedule.warmup_clips} warmup "
                f"clip(s), seed {schedule.seed}"
            )
        if target.paces != (MAX,):
            print(f"  {'':20} pace {list(target.paces)} (streaming only; batch stays max)")
        engines = target.static_engines()
        if not engines:
            print(f"  {'':20} axes unknown (engines unreadable; read at install time)")
            continue
        streams = target.static_streaming()
        modes = list(MODES) if streams else [BATCH]
        # Which engines actually run: the ones named, or the single one the
        # machine will pick from those shipped.
        # What will actually run here: the engines named (minus any this machine
        # rules out), or every engine it could auto-select between.
        selected = {
            e for e in (target.only_engines or engines) if e in engines and e not in target.blocked
        }
        rows_by_engine: dict[str, list[str]] = {}
        for engine, detail in engines.items():
            models = detail["models"] or ["(engine default)"]
            if target.only_models:
                models = [m for m in models if m in set(target.only_models)]
            rows_by_engine[engine] = [
                paced_label(
                    f"{snap}/{engine}/{model}/"
                    + (mode if variant is None else f"{mode}-{variant.label}"),
                    pace,
                )
                for model in models
                for mode in modes
                for variant in variants_for(variants, mode, engine)
                for pace in paces_for(mode, target.paces)
            ]
            total += len(rows_by_engine[engine])
            mark = (
                f"  ({target.blocked[engine]})"
                if engine in target.blocked
                else ""
                if engine in selected
                else "  (not selected)"
            )
            print(f"  {'':20} engine {engine}: {len(rows_by_engine[engine])} row(s){mark}")
            for row in rows_by_engine[engine]:
                print(f"  {'':22} {row}")
        run_here = [rows_by_engine[e] for e in engines if e in selected and e not in target.blocked]
        # Named engines all run; an unnamed target runs exactly one, so quote
        # its largest rather than the sum - a box with a GPU in it would
        # otherwise be told to plan a day around double the sweep it will start.
        if not target.only_engines:
            run_here = [max(run_here, key=len)] if run_here else []
        cells_here = sum(len(r) for r in run_here)
        realtime_here = sum(1 for rows in run_here for row in rows if row.endswith(f"@{REALTIME}"))
        will_run += cells_here
        realtime_cells += realtime_here
        realtime_seconds += realtime_here * schedule.budget(audio or 0.0)
        will_run_seconds += cells_here * schedule.budget(cfg.budget)
        if target.only_engines:
            print(f"  {'':20} engines: {target.only_engines} - each is measured in turn")
        elif len(engines) > 1:
            print(
                f"  {'':20} (one engine is chosen on the machine; only its rows will run - "
                "name them in engines: to measure both)"
            )
        _validate_points(target, engines, problems)

    print(f"\n{total} row(s) across all engines.")
    print(f"at most {will_run} will run here.")
    if realtime_cells and audio is None:
        print(
            f"{realtime_cells} realtime cell(s) take at least the corpus duration per repeat; "
            f"corpus duration unknown ({cfg.manifest} not readable), so not priced below"
        )
    elif realtime_cells:
        print(
            f"{realtime_cells} realtime cell(s) take at least {realtime_seconds / 3600:.1f} h "
            f"on their own: {audio:.0f}s of audio per pass, played in real time"
        )
    print(
        f"upper bound if every one of those spends its full {cfg.budget:.0f}s budget "
        f"on every repeat: {(will_run_seconds + realtime_seconds) / 3600:.1f} h"
    )
    if unavailable:
        print("\nthese targets will be skipped:")
        for item in unavailable:
            print(f"  - {item}")
    if problems:
        print("\nconfig problems:")
        for problem in problems:
            print(f"  - {problem}")
        raise SystemExit(1)


def _validate_points(
    target: SnapTarget, engines: dict[str, EngineInfo], problems: list[str]
) -> None:
    snap = target.snap
    variants = target.variants
    unknown_engines = sorted(set(target.only_engines) - set(engines))
    if unknown_engines:
        problems.append(
            f"{snap}: engines: names {unknown_engines}; this snap ships {sorted(engines)}"
        )
    for variant in variants:
        scope = variant.engines or tuple(engines)
        stray_engines = sorted(set(scope) - set(engines))
        if stray_engines:
            problems.append(
                f"{snap}/{variant.label}: engines: names {stray_engines}; "
                f"this snap ships {sorted(engines)}"
            )
        # A key is only meaningful on the engines the point is scoped to, so
        # that is where it has to be declared - a compute-type point scoped
        # to nvidia-gpu is not a mistake just because the cpu engine has no
        # such knob, and one scoped to nothing is a mistake as soon as any
        # engine it would run on lacks the key.
        for engine in scope:
            if engine not in engines:
                continue
            missing = sorted(set(variant.settings) - set(engines[engine]["configurations"]))
            if missing:
                problems.append(
                    f"{snap}/{variant.label}: {missing} not declared by engine "
                    f"{engine!r}; scope the point with engines: [...] or fix the name"
                )
