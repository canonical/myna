#!/usr/bin/env python3
"""soak-report.py CSV STATE_CSV --svg FILE [--done WHY] [--final-matches N]

Reads what soak-sample.py wrote, prints a table of what was measured and one
PASS:/FAIL: line per check, draws FILE (an SVG, no plotting library needed)
and exits 1 when a check failed.

The checks, and why their limits are where they are:

- restart: a watched process's pid set changes, or a required process is
  missing from a sample. Always a failure: a daemon that crashes and comes
  back hides every leak behind a fresh heap.
- steady growth: after a warm-up (the first quarter of the run, where the
  model loads and the allocators settle) a least-squares line is fitted to
  the RSS of the last 15 minutes (the whole rest of a 20-minute run). It
  fails when the line climbs by more than max(GROW_MIB, GROW_FRAC of the
  window's mean) AND explains the data (r2 >= STEADY_R2) AND is as steep in
  the window's second half as in its first (LEAK_HALVES: a leak does not
  slow down, an allocator settling does; measured 2026-12-11, the Parakeet
  server crept 4.2, then 2.4, then 1.6 MiB/min after the trim fix), which
  separates a leak from one step, noise or settling. 8 MiB over 15 minutes is half a
  MiB a minute: 30 MiB an hour, a leak a person who dictates all day would
  meet; the fraction keeps a 1.5 GB inference server from failing on page
  cache noise. File descriptors and threads use the same rule with counts
  (FD_GROW, THREAD_GROW): those never wander, so any steady climb is a leak.
  A window under 10 minutes (the smoke variant) has too few samples for a
  slope: it is reported, not gated.
- jump: after the warm-up, the median of the 3 samples after a point against
  the median of the 3 before it, so a one-sample spike does not count but a
  new level does. RSS may not step up by more than max(JUMP_MIB, JUMP_FRAC);
  fds and threads may not step by more than max(JUMP_COUNT, JUMP_FRAC).
- dictation: the daemon stayed `recording` from the first sample that said
  so to the end, the sampler did not stop early, and the words of the clip
  kept arriving in the last TAIL_SECONDS (the typed text did not lose its
  tail).
"""

# ruff: noqa: E501, UP031

import argparse
import csv
import statistics
import sys
from collections import defaultdict

GROW_MIB = 8.0
GROW_FRAC = 0.03
STEADY_R2 = 0.5
# A leak climbs as fast late as early; an allocator settling (glibc arenas, ORT scratch) slows.
LEAK_HALVES = 0.75
FD_GROW = 8
THREAD_GROW = 4
JUMP_MIB = 48.0
JUMP_FRAC = 0.20
JUMP_COUNT = 16
WINDOW_S = 900
MIN_WINDOW_S = 600
TAIL_SECONDS = 75
MIN_TAIL_WORDS = 2
KIB = 1024.0

COLS = ("rss_kb", "pss_kb", "cpu_s", "fds", "threads")


def load(path):
    series = defaultdict(list)
    missing = defaultdict(list)
    with open(path) as f:
        for row in csv.DictReader(f):
            t = float(row["t"])
            if not row["pids"]:
                missing[row["proc"]].append(t)
                continue
            series[row["proc"]].append((t, row["pids"], *(float(row[c]) for c in COLS)))
    return series, missing


def ols(points):
    """slope, r2 of (x, y) points."""
    n = len(points)
    if n < 3:
        return 0.0, 0.0
    mx = sum(x for x, _ in points) / n
    my = sum(y for _, y in points) / n
    sxx = sum((x - mx) ** 2 for x, _ in points)
    sxy = sum((x - mx) * (y - my) for x, y in points)
    syy = sum((y - my) ** 2 for _, y in points)
    if sxx == 0 or syy == 0:
        return 0.0, 0.0
    return sxy / sxx, (sxy * sxy) / (sxx * syy)


def steps(values, times, after):
    """(time, before, after_level) of every persistent step past `after`."""
    out = []
    for i in range(3, len(values) - 2):
        if times[i] < after:
            continue
        before = statistics.median(values[i - 3 : i])
        level = statistics.median(values[i : i + 3])
        out.append((times[i], before, level))
    return out


def analyse(series, missing, duration, report):
    warm = duration * 0.25
    window_start = max(duration - WINDOW_S, warm)
    gated = duration - window_start >= MIN_WINDOW_S
    rows = []
    for name in sorted(set(series) | set(missing)):
        pts = series.get(name, [])
        if name in missing:
            report(
                False,
                f"{name}: missing from {len(missing[name])} sample(s), first at {missing[name][0]:.0f} s",
            )
        if not pts:
            continue
        pids = {p[1] for p in pts}
        report(len(pids) == 1, f"{name}: no restart (pids {', '.join(sorted(pids))})")
        times = [p[0] for p in pts]
        rss = [p[2] / KIB for p in pts]
        fds = [p[5] for p in pts]
        threads = [p[6] for p in pts]
        win = [(t, r) for t, r in zip(times, rss, strict=True) if t >= window_start]
        slope, r2 = ols(win)
        span = (win[-1][0] - win[0][0]) if len(win) > 1 else 0
        growth = slope * span
        mean = statistics.fmean(r for _, r in win) if win else 0.0
        limit = max(GROW_MIB, GROW_FRAC * mean)
        rows.append((name, rss, pts, slope * 60, r2, growth, limit, fds, threads))
        mid = (win[0][0] + win[-1][0]) / 2 if win else 0
        first, _ = ols([w for w in win if w[0] <= mid])
        second, _ = ols([w for w in win if w[0] >= mid])
        steady = r2 >= STEADY_R2 and second >= LEAK_HALVES * first
        if gated:
            report(
                not (growth > limit and steady),
                f"{name}: halves {first * 60:+.2f}, {second * 60:+.2f} MiB/min; RSS slope {slope * 60:+.2f} MiB/min (r2 {r2:.2f}), {growth:+.1f} MiB over the last "
                f"{span / 60:.0f} min, limit {limit:.1f} MiB",
            )
            for label, vals, grow_min in (("fds", fds, FD_GROW), ("threads", threads, THREAD_GROW)):
                w = [(t, v) for t, v in zip(times, vals, strict=True) if t >= window_start]
                s, r = ols(w)
                g = s * span
                lim = max(grow_min, 0.1 * (statistics.fmean(v for _, v in w) if w else 0))
                report(
                    not (g > lim and r >= STEADY_R2),
                    f"{name}: {label} slope {s * 60:+.2f}/min, {g:+.1f} over the window, limit {lim:.0f}",
                )
        else:
            print(
                f"NOTE: {name}: RSS slope {slope * 60:+.2f} MiB/min over a window too short to gate"
            )
        for t, before, level in steps(rss, times, warm):
            lim = max(JUMP_MIB, JUMP_FRAC * before)
            if level - before > lim:
                report(
                    False,
                    f"{name}: RSS jumped {before:.0f} -> {level:.0f} MiB at {t:.0f} s (limit {lim:.0f} MiB)",
                )
                break
        else:
            report(True, f"{name}: no RSS jump past max({JUMP_MIB:.0f} MiB, {JUMP_FRAC:.0%})")
        for label, vals in (("fds", fds), ("threads", threads)):
            for t, before, level in steps(vals, times, warm):
                lim = max(JUMP_COUNT, JUMP_FRAC * before)
                if abs(level - before) > lim:
                    report(
                        False,
                        f"{name}: {label} jumped {before:.0f} -> {level:.0f} at {t:.0f} s (limit {lim:.0f})",
                    )
                    break
            else:
                report(True, f"{name}: no {label} jump")
    return rows


def table(rows):
    print(
        "%-15s %8s %8s %8s %10s %5s %8s %6s %7s"
        % ("process", "rss0", "rss-med", "rss-max", "MiB/min", "r2", "cpu-s", "fds", "threads")
    )
    for name, rss, pts, slope, r2, _growth, _limit, fds, threads in rows:
        print(
            "%-15s %8.1f %8.1f %8.1f %+10.3f %5.2f %8.1f %3d-%-3d %3d-%-3d"
            % (
                name,
                rss[0],
                statistics.median(rss),
                max(rss),
                slope,
                r2,
                pts[-1][4] - pts[0][4],
                min(fds),
                max(fds),
                min(threads),
                max(threads),
            )
        )


def dictation(state_path, done, final_matches, duration, report):
    with open(state_path) as f:
        rows = [
            (float(r["t"]), r["state"], int(r["matches"]), int(r["plain_chars"]))
            for r in csv.DictReader(f)
        ]
    first = next((i for i, r in enumerate(rows) if r[1] == "recording"), None)
    report(first is not None, "the daemon reached recording")
    if first is None:
        return
    odd = [r for r in rows[first:] if r[1] != "recording"]
    report(
        not odd,
        "the daemon stayed recording to the end of the soak"
        + (f" (it said {odd[0][1]} at {odd[0][0]:.0f} s)" if odd else ""),
    )
    report(done in ("done", "stop"), f"the sampler ran to its time (ended: {done})")
    last_t = rows[-1][0]
    before = [r for r in rows if r[0] <= last_t - TAIL_SECONDS]
    base = before[-1][2] if before else 0
    final = final_matches if final_matches is not None else rows[-1][2]
    report(
        final - base >= MIN_TAIL_WORDS,
        f"the last {TAIL_SECONDS} s of audio typed {final - base} clip word(s) (want {MIN_TAIL_WORDS}); "
        f"{final} typed in all",
    )
    stalls = [i for i in range(first + 1, len(rows)) if rows[i][3] == rows[i - 1][3]]
    longest = run = 0
    for i in range(first + 1, len(rows)):
        run = run + 1 if rows[i][3] == rows[i - 1][3] else 0
        longest = max(longest, run)
    print(
        f"NOTE: typed text stood still for at most {longest} consecutive samples ({len(stalls)} in all)"
    )


def svg(rows, duration, path):
    w, ph, pad = 900, 96, 24
    colors = {"rss": "#1f77b4", "pss": "#2ca02c", "fds": "#d62728", "threads": "#9467bd"}
    height = pad + len(rows) * (ph + pad)
    out = [
        f'<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{height}" font-family="monospace" font-size="11">',
        f'<rect width="{w}" height="{height}" fill="white"/>',
    ]
    left, plot = 70, 640

    def line(xs, ys, lo, hi, y0, color):
        span = (hi - lo) or 1
        pts = " ".join(
            "%.1f,%.1f" % (left + x / (duration or 1) * plot, y0 + ph - (y - lo) / span * ph)
            for x, y in zip(xs, ys, strict=True)
        )
        return f'<polyline fill="none" stroke="{color}" stroke-width="1.2" points="{pts}"/>'

    for i, (name, rss, pts, slope, _r2, *_rest, fds, threads) in enumerate(rows):
        y0 = pad + i * (ph + pad)
        xs = [p[0] for p in pts]
        pss = [p[3] / KIB for p in pts]
        lo, hi = min(rss + pss), max(rss + pss)
        out.append(
            f'<rect x="{left}" y="{y0}" width="{plot}" height="{ph}" fill="none" stroke="#bbb"/>'
        )
        out.append(f'<text x="4" y="{y0 + 12}" font-weight="bold">{name}</text>')
        out.append(f'<text x="4" y="{y0 + 26}">{slope:+.2f} MiB/min</text>')
        out.append(f'<text x="{left - 4}" y="{y0 + 10}" text-anchor="end">{hi:.0f}</text>')
        out.append(f'<text x="{left - 4}" y="{y0 + ph}" text-anchor="end">{lo:.0f}</text>')
        out.append(line(xs, rss, lo, hi, y0, colors["rss"]))
        out.append(line(xs, pss, lo, hi, y0, colors["pss"]))
        flo, fhi = min(fds + threads), max(fds + threads)
        out.append(line(xs, fds, flo, fhi, y0, colors["fds"]))
        out.append(line(xs, threads, flo, fhi, y0, colors["threads"]))
        out.append(
            f'<text x="{left + plot + 8}" y="{y0 + 12}" fill="{colors["rss"]}">RSS {rss[0]:.0f} to {rss[-1]:.0f} MiB</text>'
        )
        out.append(
            f'<text x="{left + plot + 8}" y="{y0 + 26}" fill="{colors["pss"]}">PSS {pss[0]:.0f} to {pss[-1]:.0f} MiB</text>'
        )
        out.append(
            f'<text x="{left + plot + 8}" y="{y0 + 40}" fill="{colors["fds"]}">fds {fds[0]:.0f} to {fds[-1]:.0f}</text>'
        )
        out.append(
            f'<text x="{left + plot + 8}" y="{y0 + 54}" fill="{colors["threads"]}">threads {threads[0]:.0f} to {threads[-1]:.0f}</text>'
        )
        out.append(f'<text x="{left}" y="{y0 + ph + 12}">0</text>')
        out.append(
            f'<text x="{left + plot}" y="{y0 + ph + 12}" text-anchor="end">{duration / 60:.0f} min</text>'
        )
    out.append("</svg>")
    with open(path, "w") as f:
        f.write("\n".join(out) + "\n")


def main(argv=None):
    ap = argparse.ArgumentParser()
    ap.add_argument("csv")
    ap.add_argument("state")
    ap.add_argument("--svg", required=True)
    ap.add_argument("--done", default="done")
    ap.add_argument("--final-matches", type=int)
    args = ap.parse_args(argv)
    series, missing = load(args.csv)
    if not series:
        print("FAIL: the sampler wrote no process rows")
        return 1
    duration = max(p[0] for pts in series.values() for p in pts)
    failed = []

    def report(ok, text):
        print(("PASS: " if ok else "FAIL: ") + text)
        if not ok:
            failed.append(text)

    rows = analyse(series, missing, duration, report)
    dictation(args.state, args.done, args.final_matches, duration, report)
    table(rows)
    svg(rows, duration, args.svg)
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
