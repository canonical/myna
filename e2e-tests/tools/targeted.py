#!/usr/bin/env python3
"""Run only some suites of the E2E matrix, and judge a targeted run against a full one.

    targeted.py plan --suites "a b" [--targets "gnome:noble kde:resolute"]
    targeted.py judge --base-jobs FILE --suites "a b" [--targets ...]
                      --changed FILE

`plan` writes GITHUB_OUTPUT lines: the matrix keys of e2e.yml (release, desktop,
shard, exclude) that cover exactly the shards holding those suites on those
desktop:release pairs (default: every pair of the full matrix). A shard runs
whole: the other suites in it rerun too, so a run that was red in the shard
for a suite not named is still answered.

`judge` is the landing rule (.kb/ci-tiers.md): a full run on commit A that is
green except the suites S, plus a targeted run of S on B, is Ready for B when B
touches only e2e-tests/ (not vm/). It reads the jobs of A's run (`gh run view
--json jobs`) and the files B changes over A, and exits 1, saying why, when the
rule does not hold.
"""

from __future__ import annotations

import argparse
import itertools
import json
import os
import re
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent.parent
FULL = [
    "gnome:noble",
    "gnome:resolute",
    "gnome:stonking",
    "xubuntu:noble",
    "kde:resolute",
    "kde:stonking",
]
DESKTOPS = ("gnome", "xubuntu", "kde")


def read_suites() -> dict[str, dict]:
    """Every suite: its shard and the desktops it runs on."""
    out = {}
    for path in sorted((HERE / "suites").glob("*.sh")):
        if path.stem == "lib":
            continue
        text = path.read_text()
        shard = re.search(r"^# shard: (\d+)$", text, re.M)
        desktops = re.search(r"^# desktops: (.*)$", text, re.M)
        out[path.stem] = {
            "shard": int(shard.group(1)) if shard else None,
            "desktops": desktops.group(1).split() if desktops else list(DESKTOPS),
            "opt_in": bool(re.search(r"^# opt-in$", text, re.M)),
        }
    return out


def parse_targets(targets: str) -> list[tuple[str, str]]:
    pairs = targets.split() or FULL
    out = []
    for pair in pairs:
        desktop, _, release = pair.partition(":")
        if desktop not in DESKTOPS or release not in {"noble", "resolute", "stonking"}:
            raise SystemExit(f"target {pair!r}: want desktop:release, such as gnome:noble")
        if pair not in FULL:
            raise SystemExit(f"target {pair!r} is not in the matrix ({' '.join(FULL)})")
        out.append((desktop, release))
    return out


def parse_suites(names: str, suites: dict[str, dict]) -> list[str]:
    wanted = names.split()
    if not wanted:
        raise SystemExit("name at least one suite")
    unknown = [n for n in wanted if n not in suites]
    if unknown:
        raise SystemExit(f"no such suite: {' '.join(unknown)}")
    bad = [n for n in wanted if suites[n]["shard"] is None]
    if bad:
        raise SystemExit(f"suite without a shard header: {' '.join(bad)}")
    return wanted


def needed(wanted: list[str], targets: list[tuple[str, str]], suites: dict) -> set:
    """(desktop, release, shard) of every job that has a named suite to run."""
    return {
        (desktop, release, suites[name]["shard"])
        for name in wanted
        for desktop, release in targets
        if desktop in suites[name]["desktops"]
    }


def plan(names: str, targets: str) -> dict[str, str]:
    suites = read_suites()
    wanted = parse_suites(names, suites)
    jobs = needed(wanted, parse_targets(targets), suites)
    if not jobs:
        raise SystemExit("none of those suites runs on those desktops")
    releases = sorted({r for _, r, _ in jobs})
    desktops = sorted({d for d, _, _ in jobs})
    shards = sorted({s for _, _, s in jobs})
    exclude = [
        {"desktop": d, "release": r, "shard": str(s)}
        for d, r, s in itertools.product(desktops, releases, shards)
        if (d, r, s) not in jobs
    ]
    return {
        "release": json.dumps(releases),
        "desktop": json.dumps(desktops),
        "shard": json.dumps([str(s) for s in shards]),
        "exclude": json.dumps(exclude),
        "jobs": str(len(jobs)),
    }


def job_key(name: str) -> tuple[str, str, int] | None:
    """(desktop, release, shard) of a job named `e2e (noble, 3)` or `e2e (kde, resolute, 3)`."""
    m = re.fullmatch(
        r"(?:e2e / )?e2e \((?:(xubuntu|kde), )?(noble|resolute|stonking), (\d+)\)", name
    )
    return (m.group(1) or "gnome", m.group(2), int(m.group(3))) if m else None


def judge(base_jobs: list[dict], names: str, targets: str, changed: list[str]) -> tuple[bool, str]:
    suites = read_suites()
    wanted = parse_suites(names, suites)
    covered = needed(wanted, parse_targets(targets), suites)
    # What B changes over A: the E2E scripts and tools, not the image (vm/) or the product.
    outside = [
        f for f in changed if not f.startswith("e2e-tests/") or f.startswith("e2e-tests/vm/")
    ]
    if outside:
        return False, f"B touches more than e2e-tests/ outside vm/: {', '.join(outside[:5])}"
    failed = [j for j in base_jobs if j.get("conclusion") not in ("success", "skipped", None, "")]
    unfinished = [j for j in base_jobs if j.get("status") != "completed"]
    if unfinished:
        return False, f"A's run has unfinished jobs: {unfinished[0]['name']}"
    uncovered = []
    for j in failed:
        key = job_key(j["name"])
        if key is not None and key in covered:
            continue
        if key is None and re.fullmatch(r"(e2e-result|ready-result|e2e / e2e-result)", j["name"]):
            continue
        uncovered.append(j["name"])
    if uncovered:
        return False, f"A's run failed outside those suites: {', '.join(uncovered[:5])}"
    return True, f"A's full run is green except {len(failed)} job(s) the targeted run covers"


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    sub = ap.add_subparsers(dest="cmd", required=True)
    p = sub.add_parser("plan")
    p.add_argument("--suites", required=True)
    p.add_argument("--targets", default="")
    j = sub.add_parser("judge")
    j.add_argument("--base-jobs", required=True)
    j.add_argument("--suites", required=True)
    j.add_argument("--targets", default="")
    j.add_argument("--changed", required=True)
    args = ap.parse_args()
    if args.cmd == "plan":
        out = plan(args.suites, args.targets)
        lines = [f"{k}={v}" for k, v in out.items()]
        target = os.environ.get("GITHUB_OUTPUT")
        if target:
            with open(target, "a") as f:
                f.write("\n".join(lines) + "\n")
        print("\n".join(lines))
        return 0
    jobs = json.loads(Path(args.base_jobs).read_text())
    jobs = jobs["jobs"] if isinstance(jobs, dict) else jobs
    changed = [line for line in Path(args.changed).read_text().splitlines() if line]
    ok, why = judge(jobs, args.suites, args.targets, changed)
    print(("ready: " if ok else "not ready: ") + why)
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
