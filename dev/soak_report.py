#!/usr/bin/env python3
"""Reads a soak's samples and says which process grew.

The first ``warmup`` seconds are dropped. Per process and per metric the
drift is how far the last ``window`` seconds sit above the first ``window``
seconds after the warm-up, as a fraction of the latter. Memory is compared by
median. Descriptors, threads and sockets are compared by their lowest value:
a daemon holds more of them while a session records, and a sampler whose period
is a multiple of the session period lands on the same phase every time, so a
median shows a step the first time that phase slips (a 7.5 h lab soak read
+30..59% on a daemon whose idle count never moved). A leak raises the floor.
Over ``limit`` is a leak until proved otherwise.

    python3 dev/soak_report.py samples.jsonl [--warmup 1800] [--window 1800]
"""

from __future__ import annotations

import argparse
import json
import statistics
import sys
from pathlib import Path

METRICS = ("rss_kb", "fds", "threads", "sockets")


def load(path: Path) -> list[dict]:
    rows = []
    for line in path.read_text().splitlines():
        if line.startswith("{") and '"pid"' in line:
            rows.append(json.loads(line))
    return rows


def drift(
    rows: list[dict], warmup: float, window: float, limit: float
) -> list[tuple[str, int, str, float, float, float, bool]]:
    """``(comm, pid, metric, early, late, drift, over)`` per process seen for
    longer than the warm-up and two windows."""
    if not rows:
        return []
    start = min(r["t"] for r in rows)
    by_pid: dict[int, list[dict]] = {}
    for row in rows:
        by_pid.setdefault(row["pid"], []).append(row)
    out = []
    for pid, series in sorted(by_pid.items()):
        series.sort(key=lambda r: r["t"])
        first_seen = series[0]["t"]
        base = max(start + warmup, first_seen + warmup)
        if series[-1]["t"] - base < 2 * window:
            continue
        early = [r for r in series if base <= r["t"] < base + window]
        late = [r for r in series if r["t"] > series[-1]["t"] - window]
        for metric in METRICS:
            level = statistics.median if metric == "rss_kb" else min
            a = level(r[metric] for r in early)
            b = level(r[metric] for r in late)
            change = (b - a) / a if a else (1.0 if b else 0.0)
            # A handful of descriptors or threads is noise, not a leak.
            small = metric != "rss_kb" and abs(b - a) < 3
            out.append(
                (
                    series[-1]["comm"],
                    pid,
                    metric,
                    a,
                    b,
                    change,
                    change > limit and not small,
                )
            )
    return out


def empty_clips(path: Path, limit: float = 0.05) -> list[tuple[str, int, int]]:
    """Clips whose sessions read empty more often than ``limit``: (clip, empty,
    total). A clip that reads empty every time is a driver or backend finding,
    and every other number of the soak is suspect until it is explained."""
    seen: dict[str, list[int]] = {}
    for line in path.read_text().splitlines():
        if not line.startswith("{"):
            continue
        row = json.loads(line)
        if "clip" not in row:
            continue
        counts = seen.setdefault(row["clip"], [0, 0])
        counts[1] += 1
        counts[0] += not row.get("chars")
    return [(clip, e, n) for clip, (e, n) in seen.items() if e / n > limit]


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("samples", type=Path)
    ap.add_argument("--warmup", type=float, default=1800)
    ap.add_argument("--window", type=float, default=1800)
    ap.add_argument("--sessions", type=Path, help="sessions.jsonl: flag clips that read empty")
    ap.add_argument("--limit", type=float, default=0.05)
    args = ap.parse_args(argv)
    rows = load(args.samples)
    table = drift(rows, args.warmup, args.window, args.limit)
    if not table:
        print("soak: no process was sampled long enough to judge", file=sys.stderr)
        return 2
    print(f"{'process':24} {'pid':>7} {'metric':8} {'early':>10} {'late':>10} {'drift':>8}")
    for comm, pid, metric, early, late, change, over in table:
        flag = "  <-- over" if over else ""
        print(
            f"{comm[:24]:24} {pid:>7} {metric:8} {early:>10.0f} {late:>10.0f} {change:>+8.1%}{flag}"
        )
    bad = empty_clips(args.sessions) if args.sessions and args.sessions.exists() else []
    for clip, empty, total in bad:
        print(f"{clip}: empty in {empty} of {total} sessions  <-- over")
    return 1 if bad or any(row[-1] for row in table) else 0


if __name__ == "__main__":
    sys.exit(main())
