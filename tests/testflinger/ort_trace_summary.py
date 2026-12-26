#!/usr/bin/env python3
"""The costliest operators, kernels and copies in ORT profiler traces.

Usage: ort_trace_summary.py TRACE.json...  (what ``enable_profiling`` writes).
"""

from __future__ import annotations

import json
import sys
from collections import defaultdict


def main(paths: list[str]) -> int:
    totals: dict[tuple[str, str], list[float]] = defaultdict(list)
    runs = 0
    for path in paths:
        for event in json.load(open(path)):  # noqa: SIM115
            if event.get("ph") != "X":
                continue
            name = event.get("name", "")
            if name == "model_run":
                runs += 1
            totals[(event.get("cat", ""), name)].append(event.get("dur", 0) / 1000.0)
    sys.stdout.write(f"{len(paths)} trace(s), {runs} encoder runs\n")
    sys.stdout.write(f"{'category':16} {'name':56} {'n':>6} {'total ms':>10} {'mean ms':>9}\n")
    ranked = sorted(totals.items(), key=lambda kv: -sum(kv[1]))
    for (cat, name), v in ranked[:40]:
        sys.stdout.write(
            f"{cat:16} {name[:56]:56} {len(v):>6} {sum(v):>10.1f} {sum(v) / len(v):>9.3f}\n"
        )
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
