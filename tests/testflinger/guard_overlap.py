#!/usr/bin/env python3
"""Where the language detector sits beside the decode, per session.

    guard_overlap.py ZONES_DIR_OR_JSONL...

For each detector run that starts together with a decode: when the detector
and the decodes start and end (ms from the session's first zone), and how far
the detector ends past the last decode (positive means it was on the critical
path).
"""

from __future__ import annotations

import json
import statistics
import sys
from pathlib import Path

CHAIN_NS = 20_000_000


def load(paths: list[str]) -> list[dict[str, int | str]]:
    files: list[Path] = []
    for raw in paths:
        p = Path(raw)
        files += sorted(p.glob("*.jsonl")) if p.is_dir() else [p]
    return sorted(
        (json.loads(line) for f in files for line in f.read_text().splitlines() if line),
        key=lambda r: int(r["s"]),
    )


def chains(
    events: list[dict[str, int | str]],
) -> list[tuple[dict[str, int | str], list[dict[str, int | str]]]]:
    """Each detector run that starts a session, with the decodes that run
    back to back from the moment it started (a burst push starts both at
    once; sessions that follow each other have no gap to split them by)."""
    det = [e for e in events if e["n"] == "guard.detect"]
    dec = [e for e in events if e["n"] == "transcribe"]
    out = []
    previous_end: dict[int, int] = {}
    for d in det:
        t, s0 = int(d["t"]), int(d["s"])
        if t in previous_end and s0 - previous_end[t] < CHAIN_NS:
            previous_end[t] = s0 + int(d["d"])
            continue
        previous_end[t] = s0 + int(d["d"])
        first = [c for c in dec if abs(int(c["s"]) - s0) <= CHAIN_NS]
        if not first:
            continue
        thread = first[0]["t"]
        chain = [first[0]]
        for c in dec:
            if c["t"] == thread and int(c["s"]) > int(chain[-1]["s"]):
                if int(c["s"]) - (int(chain[-1]["s"]) + int(chain[-1]["d"])) > CHAIN_NS:
                    break
                chain.append(c)
        out.append((d, chain))
    return out


def ms(ns: int) -> float:
    return ns / 1e6


def main(paths: list[str]) -> int:
    rows = []
    events = load(paths)
    anchors = chains(events)
    seen: dict[int, list[dict[str, int | str]]] = {}
    for e in events:
        if e["n"] == "guard.detect":
            seen.setdefault(int(e["t"]), []).append(e)
    for d, chain in anchors:
        runs = [d]
        end = int(d["s"]) + int(d["d"])
        for e in seen[int(d["t"])]:
            if int(e["s"]) > int(d["s"]) and int(e["s"]) - end < CHAIN_NS:
                runs.append(e)
                end = int(e["s"]) + int(e["d"])
        t0 = min(int(d["s"]), int(chain[0]["s"]))
        c1 = max(int(c["s"]) + int(c["d"]) for c in chain)
        rows.append(
            {
                "detect_start": ms(int(d["s"]) - t0),
                "detect_ms": ms(end - int(d["s"])),
                "detector_runs": len(runs),
                "decode_start": ms(int(chain[0]["s"]) - t0),
                "decode_end": ms(c1 - t0),
                "decode_busy": ms(sum(int(c["d"]) for c in chain)),
                "decodes": len(chain),
                "detect_past_decode": ms(end - c1),
            }
        )
    if not rows:
        sys.stdout.write("no session ran the detector beside a decode\n")
        return 1
    sys.stdout.write(f"{len(rows)} sessions with the detector\n")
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
