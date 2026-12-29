#!/usr/bin/env python3
"""Lays the segments of a chained soak end to end and judges each process.

    python3 dev/soak_join.py SEG1_DIR [SEG2_DIR ...] --out DIR

Every segment dir holds the lab job's ``samples.jsonl``, ``sessions.jsonl`` and
``segment.json`` (tests/testflinger/soak.sh). A segment is a fresh process
tree on a machine the lab resets between jobs, so the series are joined on one
clock (each segment starts where the last one's last sample ended) and
every pid is renumbered per segment; a process is judged over the segment it
lived in, with that segment's own warm-up and window. Writes the joined
``samples.jsonl`` and ``sessions.jsonl`` to DIR and prints soak_report's
verdict per segment: exit 1 when any segment has a process over the limit.
"""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

import soak_report

PID_STRIDE = 10_000_000


def join(segments: list[Path]) -> tuple[list[dict], list[str], list[dict]]:
    """The samples (clock continued, pids renumbered), the sessions lines and
    each segment's metadata."""
    samples: list[dict] = []
    sessions: list[str] = []
    metas: list[dict] = []
    offset = 0.0
    for n, seg in enumerate(segments, 1):
        meta = json.loads((seg / "segment.json").read_text())
        rows = soak_report.load(seg / "samples.jsonl")
        begin = min((r["t"] for r in rows), default=0.0)
        end = max((r["t"] for r in rows), default=0.0)
        for row in rows:
            row = dict(row)
            row["t"] = row["t"] - begin + offset
            row["pid"] = n * PID_STRIDE + row["pid"]
            row["segment"] = n
            samples.append(row)
        sessions_file = seg / "sessions.jsonl"
        if sessions_file.exists():
            sessions += [
                json.dumps({**json.loads(x), "segment": n})
                for x in sessions_file.read_text().splitlines()
                if x.startswith("{")
            ]
        metas.append({**meta, "segment": n, "begin": offset, "end": offset + end - begin})
        offset += end - begin + 1.0
    return samples, sessions, metas


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("segments", type=Path, nargs="+")
    ap.add_argument("--out", type=Path, required=True)
    args = ap.parse_args(argv)
    samples, sessions, metas = join(args.segments)
    args.out.mkdir(parents=True, exist_ok=True)
    (args.out / "samples.jsonl").write_text("".join(json.dumps(r) + "\n" for r in samples))
    (args.out / "sessions.jsonl").write_text("".join(x + "\n" for x in sessions))
    (args.out / "segments.json").write_text(json.dumps(metas, indent=2) + "\n")
    worst = 0
    for meta in metas:
        mine = args.out / f"segment-{meta['segment']}.jsonl"
        mine.write_text(
            "".join(json.dumps(r) + "\n" for r in samples if r["segment"] == meta["segment"])
        )
        mine_sessions = args.out / f"segment-{meta['segment']}-sessions.jsonl"
        mine_sessions.write_text(
            "".join(x + "\n" for x in sessions if json.loads(x)["segment"] == meta["segment"])
        )
        print(
            f"soak: segment {meta['segment']} ({meta['engine']}, {meta['hours']} h on"
            f" {meta.get('host', '?')}, {meta['commit'][:9]})"
        )
        worst = max(
            worst,
            soak_report.main(
                [
                    str(mine),
                    "--warmup",
                    str(meta["warmup"]),
                    "--window",
                    str(meta["window"]),
                    "--sessions",
                    str(mine_sessions),
                ]
            ),
        )
        mine.unlink()
        mine_sessions.unlink()
    return 1 if worst else 0


if __name__ == "__main__":
    sys.exit(main())
