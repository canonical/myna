#!/usr/bin/env python3
"""Merge the zone files of one ``make profile`` run and print the per-stage tables.

Every process wrote JSON lines ``{p, t, n, s, d}`` (pid, tid, name, start ns,
duration ns) on ``CLOCK_MONOTONIC``; this reads them all, so a daemon, a
backend and the journey harness share one timeline. Two tables:

* zones: count, median and p95 of each timed region;
* after the stop: for every session, when each moment fell relative to the
  stop poke, as median and p95 over the sessions (``.kb/profiling.md``).
"""

from __future__ import annotations

import argparse
import json
import statistics
import sys
from collections import defaultdict
from pathlib import Path


def load(directory: Path) -> list[dict]:
    rows = []
    for path in sorted(directory.glob("*.jsonl")):
        for line in path.read_text().splitlines():
            if line.strip():
                rows.append({**json.loads(line), "file": path.stem})
    return sorted(rows, key=lambda r: r["s"])


def p95(values: list[float]) -> float:
    ordered = sorted(values)
    return ordered[min(len(ordered) - 1, round(0.95 * (len(ordered) - 1)))]


def zone_table(rows: list[dict]) -> list[str]:
    spans: dict[str, list[float]] = defaultdict(list)
    for r in rows:
        if r["d"] > 0:
            spans[r["n"]].append(r["d"] / 1e6)
    out = [f"{'zone':32} {'n':>6} {'median ms':>10} {'p95 ms':>10} {'total ms':>10}"]
    for name, v in sorted(spans.items(), key=lambda kv: -sum(kv[1])):
        out.append(
            f"{name:32} {len(v):>6} {statistics.median(v):>10.2f} {p95(v):>10.2f} {sum(v):>10.1f}"
        )
    return out


def after_stop(rows: list[dict]) -> list[str]:
    stops = [r["s"] for r in rows if r["n"] == "harness.stop_poke"][1:]
    if not stops:
        return ["no harness.stop_poke marks: not a dictation journey"]
    finals = [r["s"] for r in rows if r["n"] == "harness.field_final"]
    first: dict[str, list[float]] = defaultdict(list)
    for start in stops:
        end = next((f for f in finals if f > start), float("inf"))
        seen: dict[str, float] = {}
        for r in rows:
            if start <= r["s"] + r["d"] and r["s"] <= end:
                name = r["n"] + (" (end)" if r["d"] else "")
                seen.setdefault(name, (r["s"] + r["d"] - start) / 1e6)
        for name, at in seen.items():
            first[name].append(at)
    out = [f"{'moment after the stop poke':40} {'n':>3} {'median ms':>10} {'p95 ms':>10}"]
    for name, v in sorted(first.items(), key=lambda kv: statistics.median(kv[1])):
        out.append(f"{name:40} {len(v):>3} {statistics.median(v):>10.1f} {p95(v):>10.1f}")
    return out


def last_session(rows: list[dict]) -> list[str]:
    """Every moment and zone of one session from its stop poke to its final text."""
    stops = [r["s"] for r in rows if r["n"] == "harness.stop_poke"]
    if len(stops) < 2:
        return []
    start = stops[-1]
    final = next((r["s"] for r in rows if r["n"] == "harness.field_final" and r["s"] > start), None)
    out = [f"{'last session, ms from the stop poke':40} {'at':>9} {'for':>8} {'process':>10}"]
    for r in rows:
        if start - 1 <= r["s"] and (final is None or r["s"] <= final):
            if r["n"] == "joint" or (r["d"] and r["d"] < 500_000):
                continue
            at, took = (r["s"] - start) / 1e6, r["d"] / 1e6
            out.append(f"{r['n']:40} {at:>9.1f} {took:>8.1f} {r['file'][:10]:>10}")
    return out


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("directory", type=Path)
    args = ap.parse_args(argv)
    rows = load(args.directory)
    if not rows:
        print(f"no zone files in {args.directory}", file=sys.stderr)
        return 1
    print("\n".join(zone_table(rows)))
    print()
    print("\n".join(after_stop(rows)))
    tail = last_session(rows)
    if tail:
        print()
        print("\n".join(tail))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
