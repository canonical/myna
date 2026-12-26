#!/usr/bin/env python3
"""What an Nsight Systems capture of the NVIDIA engine spent its GPU time on.

Usage: nsys_summary.py REPORT.sqlite (``nsys export --type sqlite``, or what
``nsys stats`` leaves beside the report). Prints the kernels, the copies, the
CUDA runtime calls the CPU waited in, and the idle gaps inside the stretches
the GPU worked in (each one a run of the encoder or the joint).
"""

from __future__ import annotations

import sqlite3
import statistics
import sys

COPY = {1: "H2D", 2: "D2H", 3: "H2A", 4: "A2H", 5: "A2A", 8: "D2D", 10: "P2P"}
CLUSTER_GAP_NS = 20_000_000
SMALL_NS = 10_000


def out(text: str = "") -> None:
    sys.stdout.write(text + "\n")


def merged(spans: list[tuple[int, int]]) -> int:
    total, end = 0, 0
    for start, stop in sorted(spans):
        start = max(start, end)
        if stop > start:
            total += stop - start
            end = stop
    return total


def main(path: str) -> int:
    db = sqlite3.connect(path)
    names = dict(db.execute("select id, value from StringIds"))
    kernels = db.execute(
        "select start, end, shortName from CUPTI_ACTIVITY_KIND_KERNEL order by start"
    ).fetchall()
    copies = db.execute(
        "select start, end, copyKind, bytes from CUPTI_ACTIVITY_KIND_MEMCPY order by start"
    ).fetchall()
    sets = db.execute("select start, end from CUPTI_ACTIVITY_KIND_MEMSET").fetchall()
    gpu = sorted([(s, e) for s, e, _ in kernels] + [(s, e) for s, e, *_ in copies] + sets)
    if not gpu:
        out("no GPU activity")
        return 1

    ktime = sum(e - s for s, e, _ in kernels)
    small = [(s, e) for s, e, _ in kernels if e - s < SMALL_NS]
    out(
        f"kernels: {len(kernels)}, {ktime / 1e6:.1f} ms; under {SMALL_NS // 1000} us: "
        f"{len(small)} ({100 * len(small) / len(kernels):.0f}% of launches, "
        f"{sum(e - s for s, e in small) / 1e6:.1f} ms of GPU time)"
    )
    by_kernel: dict[str, list[int]] = {}
    for s, e, n in kernels:
        by_kernel.setdefault(names.get(n, str(n))[:70], []).append(e - s)
    out(f"{'top kernels':72} {'n':>6} {'total ms':>9} {'mean us':>8}")
    for name, v in sorted(by_kernel.items(), key=lambda kv: -sum(kv[1]))[:8]:
        out(f"{name:72} {len(v):>6} {sum(v) / 1e6:>9.1f} {statistics.mean(v) / 1e3:>8.1f}")

    out()
    out(f"{'copies':10} {'n':>6} {'MB':>9} {'total ms':>9} {'mean us':>8}")
    kinds: dict[str, list[tuple[int, int]]] = {}
    for s, e, kind, size in copies:
        kinds.setdefault(COPY.get(kind, str(kind)), []).append((e - s, size))
    for kind, v in sorted(kinds.items(), key=lambda kv: -sum(t for t, _ in kv[1])):
        out(
            f"{kind:10} {len(v):>6} {sum(b for _, b in v) / 1e6:>9.2f} "
            f"{sum(t for t, _ in v) / 1e6:>9.1f} {statistics.mean(t for t, _ in v) / 1e3:>8.1f}"
        )
    out(f"memsets: {len(sets)}, {sum(e - s for s, e in sets) / 1e6:.1f} ms")

    out()
    calls = db.execute("select start, end, nameId from CUPTI_ACTIVITY_KIND_RUNTIME").fetchall()
    by_call: dict[str, list[int]] = {}
    for s, e, n in calls:
        by_call.setdefault(names.get(n, str(n)).split("_v")[0], []).append(e - s)
    out(f"{'CUDA runtime call (CPU side)':40} {'n':>7} {'total ms':>9} {'mean us':>8}")
    for name, v in sorted(by_call.items(), key=lambda kv: -sum(kv[1]))[:8]:
        out(f"{name[:40]:40} {len(v):>7} {sum(v) / 1e6:>9.1f} {statistics.mean(v) / 1e3:>8.1f}")

    clusters: list[list[tuple[int, int]]] = [[gpu[0]]]
    for span in gpu[1:]:
        if span[0] - max(e for _, e in clusters[-1]) > CLUSTER_GAP_NS:
            clusters.append([])
        clusters[-1].append(span)
    walls = [max(e for _, e in c) - min(s for s, _ in c) for c in clusters]
    busy = [merged(c) for c in clusters]
    gaps = []
    for c in clusters:
        ends = 0
        for s, e in sorted(c):
            if ends and s - ends > 0:
                gaps.append(s - ends)
            ends = max(ends, e)
    out()
    out(
        f"GPU work stretches: {len(clusters)}, {sum(walls) / 1e6:.0f} ms in all, GPU busy "
        f"{100 * sum(busy) / sum(walls):.0f}% inside them; median stretch "
        f"{statistics.median(walls) / 1e6:.1f} ms"
    )
    long = [g for g in gaps if g > 100_000]
    out(
        f"idle gaps inside stretches: {len(gaps)}, {sum(gaps) / 1e6:.0f} ms; "
        f"over 100 us: {len(long)} ({sum(long) / 1e6:.0f} ms)"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1]))
