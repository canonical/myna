#!/usr/bin/env python3
"""Where the language detector sits beside the decode, per batch session.

    guard_overlap.py ZONES_DIR_OR_JSONL...

A session is a run of zones with no gap over a second. Batch sessions have no
``decode.partial``. For each one that ran the detector: when the detector and
the decodes start and end (ms from the session's first zone), and how far the
detector ends past the last decode (positive means it was on the critical
path).
"""

from __future__ import annotations

import json
import statistics
import sys
from pathlib import Path

GAP_NS = 1_000_000_000


def load(paths: list[str]) -> list[dict[str, int | str]]:
    files: list[Path] = []
    for raw in paths:
        p = Path(raw)
        files += sorted(p.glob("*.jsonl")) if p.is_dir() else [p]
    return sorted(
        (json.loads(line) for f in files for line in f.read_text().splitlines() if line),
        key=lambda r: int(r["s"]),
    )


def sessions(events: list[dict[str, int | str]]) -> list[list[dict[str, int | str]]]:
    out: list[list[dict[str, int | str]]] = []
    end = 0
    for e in events:
        if not out or int(e["s"]) - end > GAP_NS:
            out.append([])
        out[-1].append(e)
        end = max(end, int(e["s"]) + int(e["d"]))
    return out


def ms(ns: int) -> float:
    return ns / 1e6


def main(paths: list[str]) -> int:
    rows = []
    for ses in sessions(load(paths)):
        names = {str(e["n"]) for e in ses}
        if "guard.detect" not in names or "decode.partial" in names:
            continue
        t0 = min(int(e["s"]) for e in ses)
        det = [e for e in ses if e["n"] == "guard.detect"]
        dec = [e for e in ses if e["n"] == "transcribe"]
        if not dec:
            continue
        d0, d1 = (min(int(e["s"]) for e in det), max(int(e["s"]) + int(e["d"]) for e in det))
        c0, c1 = (min(int(e["s"]) for e in dec), max(int(e["s"]) + int(e["d"]) for e in dec))
        busy = sum(int(e["d"]) for e in dec)
        rows.append(
            {
                "detect_start": ms(d0 - t0),
                "detect_ms": ms(d1 - d0),
                "decode_start": ms(c0 - t0),
                "decode_end": ms(c1 - t0),
                "decode_busy": ms(busy),
                "decodes": len(dec),
                "detect_past_decode": ms(d1 - c1),
            }
        )
    if not rows:
        sys.stdout.write("no batch session ran the detector\n")
        return 1
    sys.stdout.write(f"{len(rows)} batch sessions with the detector\n")
    for key in rows[0]:
        values = [float(r[key]) for r in rows]
        sys.stdout.write(
            f"{key:20} median {statistics.median(values):9.1f}  max {max(values):9.1f}\n"
        )
    late = sum(1 for r in rows if r["detect_past_decode"] > 0)
    sys.stdout.write(f"detector ends after the last decode in {late} of {len(rows)}\n")
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
