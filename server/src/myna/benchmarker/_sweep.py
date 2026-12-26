"""One matrix cell, append-only results and telemetry."""

from __future__ import annotations

import asyncio
import json
import os
import pwd
import subprocess
from collections.abc import Mapping
from contextlib import suppress
from pathlib import Path
from typing import TYPE_CHECKING, Any, Self

from myna.benchmarker._pace import MAX, REALTIME
from myna.benchmarker._schedule import Schedule
from myna.benchmarker._snap_target import SnapTarget
from myna.benchmarker._summarize import SCHEMA_VERSION
from myna.benchmarker._sweep_config import Variant
from myna.benchmarker._telemetry import TelemetrySampler, summarise

if TYPE_CHECKING:
    from myna.benchmarker._bench import RecordSink
    from myna.testbed.corpus import Clip


def _chown_to_invoker(path: Path) -> None:
    """Hand a file back to the human, so the next non-sudo run can append."""
    uid = os.environ.get("SUDO_UID")
    gid = os.environ.get("SUDO_GID")
    if not uid or not gid or not path.exists():
        return
    os.chown(path, int(uid), int(gid))


def _resolve_user_home() -> None:
    """Point HOME at the invoking user so caches are not left root-owned."""
    uid = os.environ.get("SUDO_UID")
    if uid:
        with suppress(KeyError, ValueError):
            os.environ["HOME"] = pwd.getpwuid(int(uid)).pw_dir


class _JsonlWriter:
    """Append-only JSONL writer that serialises dicts one per line."""

    def __init__(self, path: Path, machine: str = "unknown"):
        self._path = path
        self._machine = machine
        self._fp = path.open("a", encoding="utf-8")
        # Audio seconds of every row written, so a cell can divide its energy.
        self.audio_fed = 0.0

    def write(self, record: Mapping[str, object]) -> None:
        self._fp.write(json.dumps(record) + "\n")
        self._fp.flush()
        audio = record.get("audio_seconds")
        if isinstance(audio, (int, float)):
            self.audio_fed += audio

    def status(self, label: str, status: str, reason: str = "") -> None:
        """Record how a row finished, so "no data" is not read as "clean".

        A clip that never ran (usability_fail cut the sweep short, or the target
        was broken outright) shows up as zero records for that label - which a
        plain WER/count table cannot distinguish from a clean pass. This is the
        one durable record of that outcome: console output from *this* run is
        gone by the time someone re-summarises the results later, which is
        exactly when it matters most. Written on success too, so a later clean
        rerun of the same row overwrites a stale failure from an earlier one.

        Carries the machine because results files get concatenated into a
        leaderboard, where a status keyed on the label alone would attach one
        host's failure to every other host's row.
        """
        self.write(
            {
                "schema_version": SCHEMA_VERSION,
                "machine": self._machine,
                "label": label,
                "status": status,
                "reason": reason,
            }
        )

    def close(self) -> None:
        self._fp.close()

    def __enter__(self) -> Self:
        return self

    def __exit__(self, *_: object) -> None:
        self.close()


# ---------------------------------------------------------------------------
# Sweep
# ---------------------------------------------------------------------------


def _sweep_one(
    *,
    target: SnapTarget,
    mode: str,
    variant: Variant | None,
    togglable: bool,
    clips_cold: list[Clip],
    clips_warm: list[Clip],
    budget: float,
    out: _JsonlWriter,
    provenance: dict[str, object],
    corpus: dict[str, str],
    resources_path: Path,
    sample_resources: bool,
    broken: list[tuple[str, str]],
    unusable: list[tuple[str, str]],
    machine: str = "unknown",
    events: RecordSink | None = None,
    schedule: Schedule | None = None,
    pace: str = MAX,
    send_keywords: bool = False,
) -> None:
    """Configure one matrix cell, then cold-sample and warm-sweep it.

    ``budget`` is per pass over the clips; the warm sweep gets one per repeat
    of ``schedule``, whose warmup clips run outside it like the cold sample.
    A ``realtime`` pass cannot finish before its audio has played, so its
    budget starts after the audio duration.

    Applying the cell belongs inside this boundary because it is the step most
    likely to fail: a value the engine refuses takes the daemon down with it,
    and that has to cost the one row that asked for it rather than every
    remaining row of the target.

    Failures are recorded against this cell only: a model that is too slow or
    broken must not cost the sweep the *other* cells of the same snap.
    """
    from myna.benchmarker._bench import AllClipsFailed, run_clips

    label = target.cell_label(mode, variant, pace)
    sampler = None
    schedule = schedule or Schedule()
    realtime = pace == REALTIME
    audio = sum(c.duration_seconds for c in clips_warm) if realtime else 0.0
    cell_budget = schedule.budget(budget + audio)
    fed = out.audio_fed

    try:
        target.apply(mode=mode, variant=variant, togglable=togglable)
        # The complete assignment this cell served under, so a row records what
        # ran and not just what it was called.
        provenance = {**provenance, "settings": dict(target.applied), "pace": pace}
        if sample_resources and target.pid is not None:
            sampler = TelemetrySampler(target.pid)
            sampler.start()
        if clips_cold:
            print(f"[{label}] cold sample ({clips_cold[0].id})")
            overran, _ = asyncio.run(
                run_clips(
                    socket=target.socket,
                    clips=clips_cold,
                    label=label,
                    cold=True,
                    streaming=target.streaming,
                    realtime=realtime,
                    provenance=provenance,
                    corpus=corpus,
                    budget_seconds=None,
                    out_fp=out,
                    events_fp=events,
                )
            )
            if overran:
                unusable.append((label, "cold sample overran"))
                out.status(label, "usability_fail", "cold sample overran")
                return

        print(f"[{label}] warm sweep (budget {cell_budget:.0f}s)")
        overran, _ = asyncio.run(
            run_clips(
                socket=target.socket,
                clips=clips_warm,
                label=label,
                cold=False,
                streaming=target.streaming,
                realtime=realtime,
                provenance={
                    **provenance,
                    "sweep_budget_seconds": budget,
                    "schedule": schedule.as_dict(),
                },
                corpus=corpus,
                budget_seconds=cell_budget,
                out_fp=out,
                events_fp=events,
                schedule=schedule,
                send_keywords=send_keywords,
            )
        )
        if overran:
            # Slower than the budget is a product verdict, not a datapoint to
            # wait out. Whatever clips landed are kept and flagged, so a partial
            # WER cannot pass as a full sweep.
            reason = f"exceeded {cell_budget:.0f}s budget"
            unusable.append((label, reason))
            out.status(label, "usability_fail", reason)
            print(f"[{label}] USABILITY FAIL: {reason}")
        else:
            out.status(label, "ok")

    except AllClipsFailed as exc:
        broken.append((label, str(exc)))
        out.status(label, "broken", str(exc))
        print(f"[{label}] FAILED: {exc} - skipping cell")
    except SystemExit as exc:
        # A cell that could not be brought up - typically a setting the engine
        # refuses, which takes the daemon down. SystemExit is not an Exception,
        # so without this clause it would escape past the catch-all below and
        # cost the target every row it had left.
        broken.append((label, str(exc)))
        out.status(label, "broken", str(exc))
        print(f"[{label}] FAILED: {exc} - skipping cell")
    except subprocess.CalledProcessError as exc:
        # Kept ahead of the catch-all: the return code is the whole diagnosis
        # for a snap command that refused, and "CalledProcessError(...)" buries it.
        broken.append((label, f"exited {exc.returncode}"))
        out.status(label, "broken", f"exited {exc.returncode}")
        print(f"[{label}] FAILED: exited {exc.returncode} - skipping cell")
    except Exception as exc:
        broken.append((label, f"{type(exc).__name__}: {exc}"))
        out.status(label, "broken", f"{type(exc).__name__}: {exc}")
        print(f"[{label}] FAILED: {type(exc).__name__}: {exc} - skipping cell")
    finally:
        if sampler is not None:
            samples = sampler.stop()
            _write_telemetry(
                resources_path,
                samples,
                audio_seconds=round(out.audio_fed - fed, 3),
                error=sampler.error,
                stamp={
                    "schema_version": SCHEMA_VERSION,
                    "machine": machine,
                    "label": label,
                    "snap": target.snap,
                },
            )


def _write_telemetry(
    path: Path,
    samples: list[dict[str, Any]],
    *,
    audio_seconds: float,
    stamp: dict[str, object],
    error: str | None = None,
) -> None:
    """Append a cell's trace and its verdict (peaks, energy, throttling).

    The verdict goes last, so a reader that keeps the last row per label
    lands on it even if it predates the ``kind`` field. ``error`` is the
    sampler's own account of a trace it could not complete.
    """
    cell = summarise(samples, audio_seconds)
    label = stamp["label"]
    rss = cell["peak_rss_mb"]
    vram = cell["peak_vram_mb"]
    energy = cell["energy_j"]
    print(
        f"[{label}] peak RSS "
        + (f"{rss} MB" if rss is not None else "--")
        + (f" / VRAM {vram} MB" if vram else " / VRAM --")
        + (
            f" / energy {energy:.1f} J ({cell['j_per_audio_s']:.3f} J/audio-s)"
            if energy is not None and cell["j_per_audio_s"] is not None
            else " / energy --"
        )
    )
    throttled = [side for side, hit in cell["throttled"].items() if hit]
    if throttled:
        reasons = ", ".join(cell["gpu_throttle_reasons"])
        print(f"[{label}] THROTTLED {'+'.join(throttled)}" + (f": {reasons}" if reasons else ""))
    with path.open("a", encoding="utf-8") as fp:
        for sample in samples:
            fp.write(json.dumps({**stamp, "kind": "sample", **sample}) + "\n")
        fp.write(
            json.dumps(
                {
                    **stamp,
                    "kind": "cell",
                    "audio_seconds": audio_seconds,
                    **cell,
                    "telemetry_error": error,
                }
            )
            + "\n"
        )
    _chown_to_invoker(path)
