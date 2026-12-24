#!/usr/bin/env python3
"""Assign every suite its `# shard: N` header so the slowest shard is as short as it can be.

    balance-shards.py [--shards N] [--write]

Reads shard-times.tsv (seconds per suite and desktop, from the [timing] lines
of a green run), models a shard on a desktop as the job's own setup plus its
suites plus one prepare per snapshot two or more of them share, and searches
for the assignment whose worst shard on any desktop is shortest. Prints the
result; --write puts it in the suites' headers. A suite with no time takes the
median of the table.
"""

import argparse
import collections
import pathlib
import random
import re
import statistics
import sys

HERE = pathlib.Path(__file__).resolve().parent.parent
DESKTOPS = ("gnome", "xubuntu", "kde")
SETUP_S = 270  # a shard job less its suites: 283 s mean over 170 shards, run 51499471847
PREPARE_S = 15  # a second suite on one snapshot adds 28 s (299 s with two suites, 271 with one)


def read_times():
    times = {}
    for line in (HERE / "shard-times.tsv").read_text().splitlines():
        if not line.strip() or line.startswith("#"):
            continue
        suite, *cells = line.split("\t")
        times[suite] = {d: float(c) for d, c in zip(DESKTOPS, cells, strict=True) if c != "-"}
    return times


def read_suites():
    suites = {}
    for path in sorted((HERE / "suites").glob("*.sh")):
        text = path.read_text()
        if path.stem == "lib" or not re.search(r"^# snapshot: ", text, re.M):
            continue
        snap = re.search(r"^# snapshot: (\S+)", text, re.M).group(1)
        if re.search(r"^# myna: store$", text, re.M):
            snap = None
        desktops = re.search(r"^# desktops: (.*)$", text, re.M)
        suites[path.stem] = {
            "snapshot": snap,
            "desktops": desktops.group(1).split() if desktops else list(DESKTOPS),
            "opt_in": bool(re.search(r"^# opt-in$", text, re.M)),
            "shard": re.search(r"^# shard: (\d+)$", text, re.M),
        }
    return suites


def model(suites, times):
    """{suite: {desktop: seconds}} for the suites that run in a normal matrix."""
    known = [v for t in times.values() for v in t.values()]
    median = statistics.median(known)
    out = {}
    for name, info in suites.items():
        if info["opt_in"]:
            continue
        out[name] = {
            d: times.get(name, {}).get(d, median if name not in times else None)
            for d in info["desktops"]
            if d in DESKTOPS
        }
        out[name] = {d: s for d, s in out[name].items() if s is not None}
    return out


def shard_costs(assign, shards, runs, suites):
    costs = {}
    for desktop in DESKTOPS:
        for shard in range(1, shards + 1):
            here = [s for s in runs if assign[s] == shard and desktop in runs[s]]
            if not here:
                continue
            snaps = collections.Counter(
                suites[s]["snapshot"] for s in here if suites[s]["snapshot"] not in (None, "bare")
            )
            costs[desktop, shard] = (
                SETUP_S
                + sum(runs[s][desktop] for s in here)
                + PREPARE_S * sum(1 for n in snaps.values() if n >= 2)
            )
    return costs


def worst(assign, shards, runs, suites):
    return max(shard_costs(assign, shards, runs, suites).values())


def busiest(assign, runs):
    """The most seconds of suites any shard runs on any desktop."""
    load = collections.Counter()
    for suite, per_desktop in runs.items():
        for desktop, seconds in per_desktop.items():
            load[desktop, assign[suite]] += seconds
    return max(load.values())


def score(assign, shards, runs, suites):
    return busiest(assign, runs), worst(assign, shards, runs, suites)


def balance(shards, runs, suites, seed=0):
    rng = random.Random(seed)
    names = sorted(runs, key=lambda s: -max(runs[s].values(), default=0))
    assign, load = {}, [0.0] * shards
    for s in names:
        k = min(range(shards), key=load.__getitem__)
        assign[s] = k + 1
        load[k] += max(runs[s].values(), default=0)
    best = score(assign, shards, runs, suites)
    for _ in range(30000):
        s = rng.choice(names)
        before = dict(assign)
        if rng.random() < 0.5:
            assign[s] = rng.randint(1, shards)
        else:
            other = rng.choice(names)
            assign[s], assign[other] = assign[other], assign[s]
        now = score(assign, shards, runs, suites)
        if now <= best:
            best = now
        else:
            assign = before
    return best, assign


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    shards = re.search(r"E2E_SHARDS=(\d+)", (HERE / "run-suite.sh").read_text()).group(1)
    parser.add_argument("--shards", type=int, default=int(shards))
    parser.add_argument("--write", action="store_true")
    args = parser.parse_args()
    suites, times = read_suites(), read_times()
    runs = model(suites, times)
    best, assign = min(
        (balance(args.shards, runs, suites, seed) for seed in range(4)), key=lambda r: r[0]
    )
    for shard in range(1, args.shards + 1):
        costs = {
            d: shard_costs(assign, args.shards, runs, suites).get((d, shard)) for d in DESKTOPS
        }
        print(
            shard,
            " ".join(f"{d}={c / 60:.1f}m" for d, c in costs.items() if c),
            [s for s in runs if assign[s] == shard],
        )
    print(f"most suites: {best[0] / 60:.1f} min, slowest shard: {best[1] / 60:.1f} min")
    if args.write:
        for name, shard in assign.items():
            path = HERE / "suites" / f"{name}.sh"
            text = path.read_text()
            text = re.sub(r"^# shard: \d+$", f"# shard: {shard}", text, count=1, flags=re.M)
            path.write_text(text)
    return 0


if __name__ == "__main__":
    sys.exit(main())
