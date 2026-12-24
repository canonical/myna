#!/usr/bin/env python3
"""Which e2e suites add no coverage the others do not already give.

    coverage-redundancy.py LCOV_DIR [--times shard-times.tsv] [--top N]

LCOV_DIR holds one lcov export per suite on one desktop set, named
SET.SUITE.lcov (SET is desktop-release, e.g. gnome-noble, kde-stonking).
Prints markdown tables, all from the lines each export executed:

  1. per suite, the lines lost if it is removed from every set, and the
     minutes it costs a Ready run (shard-times.tsv, the sets Ready runs);
  2. per suite and desktop, the lines lost if it runs on that desktop only
     elsewhere: the desktop's own lines versus those another desktop's run of
     the same suite also executes;
  3. the greedy cover: suites in the order each adds the most new lines, and
     those that add none.

Lines are what a build executed, not what a suite asserts: a suite whose lines
are all covered elsewhere may still be the only one that checks them.
"""

import argparse
import collections
import pathlib
import re
import sys

# The sets a Ready run executes, per desktop.
READY_SETS = {"gnome": 3, "xubuntu": 1, "kde": 2}
DESKTOPS = ("gnome", "xubuntu", "kde")


def read_lcov(path):
    """The (file, line) pairs a lcov export executed at least once."""
    covered = set()
    current = None
    for raw in pathlib.Path(path).read_text().splitlines():
        if raw.startswith("SF:"):
            current = raw[3:]
        elif raw.startswith("DA:") and current is not None:
            line, hits = raw[3:].split(",")[:2]
            if int(hits) > 0:
                covered.add((current, int(line)))
    return covered


def read_dir(directory):
    """{(set, suite): covered lines}"""
    runs = {}
    for path in sorted(pathlib.Path(directory).glob("*.lcov")):
        m = re.fullmatch(r"([a-z]+-[a-z]+)\.(.+)\.lcov", path.name)
        if not m:
            sys.exit(f"coverage-redundancy: {path.name} is not SET.SUITE.lcov")
        runs[(m.group(1), m.group(2))] = read_lcov(path)
    return runs


def read_times(path):
    times = {}
    for line in pathlib.Path(path).read_text().splitlines():
        if not line.strip() or line.startswith("#"):
            continue
        suite, *cells = line.split("\t")
        times[suite] = {d: float(c) for d, c in zip(DESKTOPS, cells, strict=True) if c != "-"}
    return times


def desktop_of(set_name):
    return set_name.split("-")[0]


def lost_if_removed(runs, drop):
    """Lines only the runs in `drop` execute."""
    others = set()
    for key, lines in runs.items():
        if key not in drop:
            others |= lines
    mine = set()
    for key in drop:
        mine |= runs[key]
    return mine - others


def ready_minutes(suite, times):
    per = times.get(suite)
    if not per:
        return None
    return sum(per.get(d, 0) * n for d, n in READY_SETS.items()) / 60


def per_suite(runs):
    """{suite: lines lost when it is removed from every set}"""
    suites = sorted({s for _, s in runs})
    return {s: lost_if_removed(runs, {k for k in runs if k[1] == s}) for s in suites}


def per_suite_desktop(runs):
    """{(suite, desktop): (lines lost with it removed on that desktop only,
    lines of it that no other desktop's run of the suite executes)}"""
    out = {}
    for suite in sorted({s for _, s in runs}):
        for d in DESKTOPS:
            drop = {k for k in runs if k[1] == suite and desktop_of(k[0]) == d}
            if not drop:
                continue
            own = set().union(*(runs[k] for k in drop))
            elsewhere = set().union(
                set(), *(runs[k] for k in runs if k[1] == suite and desktop_of(k[0]) != d)
            )
            out[(suite, d)] = (len(lost_if_removed(runs, drop)), len(own - elsewhere))
    return out


def greedy(runs):
    """Suites (every set at once) in the order each adds the most new lines."""
    by_suite = collections.defaultdict(set)
    for (_, suite), lines in runs.items():
        by_suite[suite] |= lines
    total = set().union(*by_suite.values()) if by_suite else set()
    covered, order, left = set(), [], dict(by_suite)
    while left:
        best = max(sorted(left), key=lambda s: len(left[s] - covered))
        gain = len(left[best] - covered)
        covered |= left.pop(best)
        order.append((best, gain, len(covered)))
    return order, len(total)


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("lcov_dir")
    default_times = pathlib.Path(__file__).resolve().parent.parent / "shard-times.tsv"
    ap.add_argument("--times", default=str(default_times))
    ap.add_argument("--top", type=int, default=0, help="rows per table (0: all)")
    args = ap.parse_args(argv)

    runs = read_dir(args.lcov_dir)
    if not runs:
        sys.exit("coverage-redundancy: no SET.SUITE.lcov in " + args.lcov_dir)
    times = read_times(args.times) if pathlib.Path(args.times).exists() else {}
    lost = per_suite(runs)

    rows = sorted(lost, key=lambda s: (len(lost[s]), -(ready_minutes(s, times) or 0)))
    rows = rows[: args.top or None]
    print("## Suites by lines lost when removed from every set\n")
    print("| suite | lines lost | min per Ready run |\n|---|---:|---:|")
    for s in rows:
        m = ready_minutes(s, times)
        print(f"| {s} | {len(lost[s])} | {'' if m is None else f'{m:.1f}'} |")

    print("\n## Per suite and desktop: lines lost there, lines no other desktop gives\n")
    print("| suite | desktop | lost if cut there | only on this desktop |\n|---|---|---:|---:|")
    table = per_suite_desktop(runs)
    keys = sorted(table, key=lambda k: (table[k][0], k))[: args.top or None]
    for suite, d in keys:
        print(f"| {suite} | {d} | {table[(suite, d)][0]} | {table[(suite, d)][1]} |")

    order, total = greedy(runs)
    print(f"\n## Greedy cover ({total} lines in all)\n")
    print("| # | suite | new lines | covered so far |\n|---:|---|---:|---:|")
    for i, (s, gain, cum) in enumerate(order, 1):
        print(f"| {i} | {s} | {gain} | {cum} |")
    print("\nAdding no line: " + (", ".join(s for s, g, _ in order if g == 0) or "none"))


if __name__ == "__main__":
    main()
