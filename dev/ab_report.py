#!/usr/bin/env python3
"""Reads an ABAB of perf-gate runs and says which metrics moved beyond the noise.

    python3 dev/ab_report.py DIR [--min-delta 0.05]

DIR holds ``ab-A<n>.json`` and ``ab-B<n>.json``, one per run of
``perf_gate.py --no-baseline-check --metrics-out``. Per journey and metric the
report lists each side's runs, their medians and the change of B over A. A
change is "beyond noise" only when it exceeds ``--min-delta`` and twice the
larger run-to-run spread of either side (max - min over the median; two runs
a side under-estimate it, and an identical tree flagged a 13% change against a
12.8% spread), and every run of one side lies on the same side of every run of
the other: a mean shifted by a slow run and fast run swapping sides is not a
change.
"""

from __future__ import annotations

import argparse
import json
import statistics
import sys
from pathlib import Path


def load(directory: Path) -> dict[str, list[dict]]:
    runs: dict[str, list[dict]] = {"A": [], "B": []}
    for side in runs:
        files = sorted(
            directory.glob(f"ab-{side}[0-9]*.json"), key=lambda p: int(p.stem.rsplit(side, 1)[1])
        )
        runs[side] = [json.loads(f.read_text())["metrics"] for f in files]
    return runs


def spread(values: list[float]) -> float:
    """Run-to-run spread as a fraction of the median; 0 for one run."""
    mid = statistics.median(values)
    if len(values) < 2 or mid == 0:
        return 0.0
    return (max(values) - min(values)) / abs(mid)


def compare(runs: dict[str, list[dict]], min_delta: float) -> list[dict]:
    """One row per journey and metric seen in every run of both sides."""
    rows = []
    first = runs["A"][0] if runs["A"] else {}
    for journey in sorted(first):
        for metric in sorted(first[journey]):
            if not all(
                journey in r and metric in r[journey] for side in runs.values() for r in side
            ):
                continue
            a = [r[journey][metric] for r in runs["A"]]
            b = [r[journey][metric] for r in runs["B"]]
            ma, mb = statistics.median(a), statistics.median(b)
            delta = (mb - ma) / ma if ma else 0.0
            noise = max(spread(a), spread(b))
            separated = max(a) < min(b) or max(b) < min(a)
            rows.append(
                {
                    "journey": journey,
                    "metric": metric,
                    "a": a,
                    "b": b,
                    "median_a": ma,
                    "median_b": mb,
                    "delta": delta,
                    "noise": noise,
                    "beyond_noise": separated and abs(delta) > max(min_delta, 2 * noise),
                }
            )
    return rows


def render(rows: list[dict]) -> str:
    lines = [f"{'journey':22} {'metric':36} {'A':>10} {'B':>10} {'B/A':>8} {'noise':>7}  verdict"]
    for r in rows:
        verdict = "BEYOND NOISE" if r["beyond_noise"] else "within noise"
        lines.append(
            f"{r['journey']:22} {r['metric']:36} {r['median_a']:10.4g} {r['median_b']:10.4g}"
            f" {r['delta']:+8.1%} {r['noise']:7.1%}  {verdict}"
        )
        lines.append(
            "    A runs: "
            + " ".join(f"{v:.4g}" for v in r["a"])
            + "   B runs: "
            + " ".join(f"{v:.4g}" for v in r["b"])
        )
    return "\n".join(lines)


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("dir", type=Path)
    ap.add_argument("--min-delta", type=float, default=0.05)
    args = ap.parse_args(argv)
    runs = load(args.dir)
    if not runs["A"] or not runs["B"]:
        print(f"ab: need runs of both sides in {args.dir}", file=sys.stderr)
        return 2
    print(f"ab: {len(runs['A'])} runs of A, {len(runs['B'])} of B")
    print(render(compare(runs, args.min_delta)))
    return 0


if __name__ == "__main__":
    sys.exit(main())
