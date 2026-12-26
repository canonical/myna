"""Snap benchmark execution and failure isolation."""

from __future__ import annotations

import argparse
import os
import sys
from contextlib import closing
from pathlib import Path
from typing import TYPE_CHECKING, Any

from myna.benchmarker._pace import paces_for
from myna.benchmarker._snap_artifacts import TargetUnavailable, show_machine
from myna.benchmarker._snap_target import SnapTarget
from myna.benchmarker._sweep import _chown_to_invoker, _JsonlWriter, _resolve_user_home, _sweep_one
from myna.benchmarker._sweep_config import BATCH, MODES, SweepConfig, load_config

if TYPE_CHECKING:
    from myna.testbed.corpus import Clip


def cmd_run(args: argparse.Namespace) -> None:
    cfg = load_config(
        Path(args.config),
        only=args.only,
        out_override=args.out,
        budget_override=args.budget,
        manifest_override=args.manifest,
    )

    if not cfg.manifest.exists():
        raise SystemExit(
            f"manifest not found: {cfg.manifest}\nRun: myna-bench download-corpus --out corpus"
        )
    if os.geteuid() != 0:
        raise SystemExit(
            "this runner installs and purges snaps, so it needs root:\n"
            f"  sudo {sys.executable} {' '.join(sys.argv)}"
        )
    _resolve_user_home()

    _check_environment(args.skip_env_check)

    from myna.testbed.corpus import load_manifest, verify_corpus

    all_clips = list(load_manifest(cfg.manifest))
    try:
        corpus = {
            "corpus_id": verify_corpus(cfg.manifest),
            "corpus_manifest": cfg.manifest.name,
        }
    except ValueError as exc:
        raise SystemExit(str(exc)) from exc
    clip_by_id = {c.id: c for c in all_clips}

    clips_cold, clips_warm = _select_clips(cfg, all_clips, clip_by_id)

    from myna.benchmarker._events import EventsFile, events_path_for
    from myna.benchmarker._summarize import resources_path_for

    cfg.out.parent.mkdir(parents=True, exist_ok=True)
    resources_path = resources_path_for(cfg.out)
    events_path = events_path_for(cfg.out)
    if not args.keep_results:
        for path in (cfg.out, resources_path, events_path):
            if path.exists():
                print(f"resetting {path}")
                path.unlink()

    from myna.benchmarker.machine import collect as collect_machine

    machine = collect_machine()
    print(
        f"\nmachine: {machine['hostname']}  cpu: {machine['cpu']}  ram: {machine['ram_gb']} GB"
        + (f"  gpu: {machine['gpu']} {machine['gpu_vram_gb']} GB" if machine["gpu"] else "")
    )
    print(f"harness: myna-bench {machine['harness']['version'] or '(unversioned source tree)'}")
    print(f"manifest: {cfg.manifest.name}  cold={len(clips_cold)} warm={len(clips_warm)} clips")
    print(f"warm-sweep budget: {cfg.budget:.0f}s per pass over the clips")
    print(
        f"schedule: {cfg.schedule.repeats} repeat(s), {cfg.schedule.warmup_clips} warmup "
        f"clip(s), seed {cfg.schedule.seed} (targets may override)"
    )
    print(f"output: {cfg.out}  events: {events_path.name}\n")

    broken: list[tuple[str, str]] = []
    unusable: list[tuple[str, str]] = []
    skipped: list[str] = []
    detected: dict[str, Any] = {}

    events = EventsFile(events_path)
    with _JsonlWriter(cfg.out, machine["hostname"]) as out, closing(events):
        out.write(machine)

        for spec in cfg.targets:
            snap = spec.get("snap", "(unnamed)")
            try:
                target = SnapTarget(spec, cfg.root, args.label_suffix, cfg.schedule, cfg.paces)
                target.check_machine(machine)
            except TargetUnavailable as exc:
                # Not packed, or nothing it ships can run here. Neither is a
                # failure to report as one: the sweep skips it and says so.
                skipped.append(str(exc))
                out.status(snap, "skipped", str(exc))
                print(f"\n=== {snap} ===\nSKIPPED: {exc}")
                continue
            print(f"\n=== {target.snap} ===")
            try:
                files = target.hash_files()
                target.start()
                installed = target.installed(files)
                for engine in target.engines_to_sweep():
                    # One install, every engine the config asks for. `use-engine`
                    # restarts the snap, so each engine comes up clean; the
                    # baseline and the applicable config points are re-read
                    # against it, since neither the knobs nor their legal values
                    # are shared between engines.
                    target.select_engine(engine)
                    if not detected:
                        # The first installed snap answers for the machine; they
                        # all would. Detection is a property of the box, not the
                        # snap.
                        detected = show_machine(target.cli)
                    provenance: dict[str, object] = {
                        "machine": machine["hostname"],
                        "cpu": machine["cpu"],
                        "ram_gb": machine["ram_gb"],
                        "gpu": machine["gpu"],
                        "gpu_vram_gb": machine["gpu_vram_gb"],
                        "provision": "snap",
                        "hardware": detected,
                        # Rows outlive the header (merge drops it), so each
                        # one says what produced it.
                        "engine": target.engine,
                        "artifacts": installed,
                        "harness": machine["harness"],
                        "os": machine["os"],
                        "gpus": machine["gpus"],
                    }
                    models = target.models()
                    togglable = target.supports_streaming()
                    cells = target.cells(list(MODES) if togglable else [BATCH])
                    described = [
                        target.cell_label(mode, variant, pace).rpartition("/")[2]
                        for mode, variant in cells
                        for pace in paces_for(mode, target.paces)
                    ]
                    print(
                        f"[{target.snap}] engine={target.engine} "
                        f"models={models or '(none reported)'} cells={described}"
                    )
                    model_axis: list[str | None] = list(models) or [None]
                    for model in model_axis:
                        # Every weight the engine offers. `use-model` restarts
                        # the snap, so each variant loads cold and only one is
                        # resident at a time - the same property the purge gives
                        # us between snaps.
                        if model:
                            target.use_model(model)
                        for mode, variant, pace in (
                            (m, v, p) for m, v in cells for p in paces_for(m, target.paces)
                        ):
                            _sweep_one(
                                target=target,
                                mode=mode,
                                variant=variant,
                                pace=pace,
                                togglable=togglable,
                                clips_cold=target.own(clips_cold),
                                clips_warm=target.own(clips_warm),
                                budget=cfg.budget,
                                out=out,
                                provenance=provenance,
                                corpus=corpus,
                                resources_path=resources_path,
                                sample_resources=not args.no_resources,
                                broken=broken,
                                unusable=unusable,
                                machine=machine["hostname"],
                                events=events,
                                schedule=target.schedule,
                                send_keywords=cfg.send_keywords,
                            )
            except SystemExit as exc:
                broken.append((target.label, str(exc)))
                out.status(target.label, "broken", str(exc))
                print(f"[{target.label}] FAILED: {exc} - skipping target")
            except Exception as exc:
                broken.append((target.label, f"{type(exc).__name__}: {exc}"))
                out.status(target.label, "broken", f"{type(exc).__name__}: {exc}")
                print(f"[{target.label}] FAILED: {type(exc).__name__}: {exc} - skipping target")
            finally:
                target.stop()

    _chown_to_invoker(cfg.out)
    _chown_to_invoker(resources_path)
    _chown_to_invoker(events_path)

    if cfg.out.exists() and cfg.out.stat().st_size:
        print("\n===================== MATRIX =====================")
        from myna.benchmarker._summarize import cmd_summarize

        # No intervals: they need numpy, which a test host may lack;
        # `summarize` prints them afterwards.
        summarize_args = argparse.Namespace(
            infile=str(cfg.out), by_category=True, sort="wer", corpus=None, ci=False
        )
        try:
            cmd_summarize(summarize_args)
        except SystemExit as exc:
            # Aggregation refusing (e.g. every target failed, so no clip rows)
            # must not bury the per-target reasons printed below, which are the
            # point of the run.
            print(f"could not summarise: {exc}")
    else:
        print("\nno results to aggregate - every target failed")

    _report_failures(skipped, unusable, broken)

    print(f"\nresults written to {cfg.out}")


def _select_clips(
    cfg: SweepConfig, all_clips: list[Clip], clip_by_id: dict[str, Clip]
) -> tuple[list[Clip], list[Clip]]:
    if cfg.cold_clip and cfg.cold_clip not in clip_by_id:
        raise SystemExit(
            f"cold_clip {cfg.cold_clip!r} not in manifest; available: {sorted(clip_by_id)[:5]}..."
        )
    clips_cold = [clip_by_id[cfg.cold_clip]] if cfg.cold_clip else []
    if cfg.warm_clip_ids:
        missing = [cid for cid in cfg.warm_clip_ids if cid not in clip_by_id]
        if missing:
            raise SystemExit(f"clips not in manifest: {missing}")
        clips_warm = [clip_by_id[cid] for cid in cfg.warm_clip_ids]
    else:
        clips_warm = [c for c in all_clips if c.id != cfg.cold_clip]

    return clips_cold, clips_warm


def _report_failures(
    skipped: list[str], unusable: list[tuple[str, str]], broken: list[tuple[str, str]]
) -> None:
    if skipped:
        print(f"\n{len(skipped)} target(s) skipped:")
        for reason in skipped:
            print(f"  - {reason}")
    if unusable:
        print(f"\n{len(unusable)} cell(s) failed the usability budget:")
        for label, why in unusable:
            print(f"  - {label}: {why}")
    if broken:
        # After the table, so it is the last thing on screen: a target missing
        # from the matrix is easy to overlook, and a silently absent row is
        # exactly how a "surprising" result gets published.
        print(f"\n{len(broken)} cell(s)/target(s) failed:")
        for label, why in broken:
            print(f"  - {label}: {why}")


def _check_environment(skip: bool) -> None:
    if not skip:
        from myna.benchmarker.guard import HARD, check_sweep_environment

        violations = check_sweep_environment()
        for violation in violations:
            print(violation)
        if [v for v in violations if v.severity == HARD]:
            raise SystemExit(
                "environment check failed - fix the above, or pass --skip-env-check to "
                "record numbers you already know are not comparable"
            )
