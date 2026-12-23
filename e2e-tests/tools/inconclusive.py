#!/usr/bin/python3 -I
"""Tell a failed e2e suite the runner's host broke from one the code broke.

A virtual runner's host stops the vCPUs now and then, longer than a 21 ms
PipeWire graph cycle, so capture loses whole cycles and the daemon ends the
dictation ("ms of audio was lost"). That says nothing about the code, but a
real regression could lose audio too. So a suite that still fails after its
retry is INCONCLUSIVE (neither passed nor failed) only when:

  - every FAIL line follows, within WINDOW seconds, a daemon loss line, and
    at least one FAIL line exists;
  - the suite reported no failure other than FAIL lines (a custom "x failed",
    a crash, no FAIL line at all keep the suite failed);
  - every loss that explains a FAIL has host-stall evidence within SLACK
    seconds: a stall of the guest's realtime probe (stall-probe.py), the
    kernel's "hrtimer: interrupt took", or cpu-sample.sh steal of STEAL %.
    CPU pressure alone is not evidence: our own load causes that.

A failed dictation that follows a starved guest (steal of STARVE_STEAL % for
STARVE_SECS seconds in the minute before it, or kswapd busy) stays a FAIL.
classify prints a "note: " line with the steal peak, the seconds over the
limit, kswapd and the slowest first text against the suite's median. The CI
guests are this starved on green runs too (24 of 40 injected failures would
have passed as starved), so the numbers are context for the reader, never a
verdict.

  inconclusive.py classify --suite-log F --journal F --cpu F --stalls F
      exit 0 INCONCLUSIVE, 1 FAIL; --json F writes the record run-suite.sh keeps
  inconclusive.py result CURRENT [--previous DIR ...] [--nights N]
      lists the records under CURRENT as a job summary and ::warning
      annotations; exit 1 when a suite is inconclusive on N nights running
"""

import argparse
import json
import re
import sys
from pathlib import Path

sys.dont_write_bytecode = True

# A FAIL this long after a loss still belongs to it: polls last 30 s and a failed
# utterance cascades.
WINDOW = 300
SKEW = 2  # seconds a FAIL may precede the loss line: the runner and the guest clocks differ
SLACK = 3  # seconds between a loss line and its evidence
STALL_MS = 40
STEAL = 5
STARVE_WINDOW = 60  # seconds before the first FAIL in which the guest must have been starved
STARVE_STEAL = 10  # percent of the vCPUs the host took, per second sampled
STARVE_SECS = 2  # seconds of it that make steal sustained

STAMP = re.compile(r"^\d{4}-\d\d-\d\dT(\d\d):(\d\d):(\d\d)(?:\.\d+)?Z ?(.*)$")
CLOCK = re.compile(r"^(?:\w{3} \d\d )?(\d\d):(\d\d):(\d\d(?:\.\d+)?)\b")
LOSS = re.compile(r"ctrl: capture lost\b.*\d+ ms of audio was lost")
HRTIMER = re.compile(r"hrtimer: interrupt took (\d+) ns")
JOURNAL = re.compile(r"\b[A-Z][a-z]{2} \d\d \d\d:\d\d:\d\d")
OTHER = re.compile(r"\b(failed|did not|never)\b", re.I)
# shot-driver.py echoes each step before running it: "gone:Changing to X
# failed" is what it looks for, not a failure.
DRIVER_STEP = re.compile(r"^shot-driver: [a-z]+:")
# A suite's evidence for a failure it already asserted (keys_report, the
# statuses a setups check saw): context, not a failure.
NOTE = "note: "
# Mesa's software-GL fallback on a VM without a GPU ("MESA-EGL: warning: egl:
# failed to create dri2 screen") names a failure but is a warning the GL
# client survives.
MESA_WARNING = re.compile(r"^(?:MESA[\w-]*: warning: |libEGL warning: )")
DICTATION = re.compile(r"\b(recording|typed|states went|field holds|history entry|LastError)\b")
KSWAPD = re.compile(r"(?<![\w-])kswapd\d*=([\d.]+)")
RECLAIM = re.compile(r"^\s+reclaim:.*\bpgscan-kswapd=(\d+)")
FIRST_TEXT = re.compile(r"ctrl: press: starting utterance|inject: (?:preedit|final|committed)\b")
STALL = re.compile(r"^(\d\d):(\d\d):(\d\d(?:\.\d+)?) stall (\d+) ms")


def secs(h, m, s):
    return int(h) * 3600 + int(m) * 60 + float(s)


def apart(a, b):
    d = abs(a - b) % 86400
    return min(d, 86400 - d)


def after(a, b):
    """Seconds from a to b on the clock, across midnight (negative: b first)."""
    return (b - a + 43200) % 86400 - 43200


def read(path):
    try:
        return Path(path).read_text(errors="replace").splitlines()
    except OSError:
        return []


def attempt_of(lines, suite):
    """The last attempt of SUITE in a whole job log, or the lines as they are."""
    if not suite:
        return lines
    start = None
    for i, line in enumerate(lines):
        if f"== {suite}: from " in line:
            start = i
    if start is None:
        return lines
    end = next(
        (i for i in range(start, len(lines)) if f"== {suite} rc=" in lines[i]),
        len(lines),
    )
    return lines[start:end]


def suite_events(lines):
    """(time of day, text) of every stamped suite line."""
    out = []
    for line in lines:
        m = STAMP.match(line)
        if m:
            out.append((secs(*m.group(1, 2, 3)), m.group(4)))
    return out


def losses(journal):
    out = []
    for line in journal:
        m = CLOCK.match(line)
        if m and LOSS.search(line):
            out.append(secs(*m.group(1, 2, 3)))
    return out


def evidence(journal, cpu, stalls):
    """(time of day, what) of every sign the host stopped the guest."""
    out = []
    for line in journal:
        m, h = CLOCK.match(line), HRTIMER.search(line)
        if m and h and int(h.group(1)) >= STALL_MS * 1_000_000:
            out.append(
                (
                    secs(*m.group(1, 2, 3)),
                    f"kernel hrtimer: interrupt took {int(h.group(1)) // 1_000_000} ms",
                )
            )
    for line in cpu:
        f = line.split()
        if len(f) >= 3 and CLOCK.match(f[0]) and f[2].isdigit() and int(f[2]) >= STEAL:
            m = CLOCK.match(f[0])
            out.append((secs(*m.group(1, 2, 3)), f"guest steal {f[2]} %"))
    for line in stalls:
        m = STALL.match(line)
        if m and int(m.group(4)) >= STALL_MS:
            out.append((secs(*m.group(1, 2, 3)), f"probe stall {m.group(4)} ms"))
    return out


def pressure(cpu):
    """(steal samples, kswapd signs): [(time, %)] and [(time, text)]. Only the
    named columns and annotation lines are read, so a column added to
    cpu-sample.sh changes nothing here."""
    steal, kswapd, now = [], [], None
    for line in cpu:
        f = line.split()
        m = CLOCK.match(f[0]) if f else None
        if m and len(f) >= 3 and f[2].isdigit() and not line[0].isspace():
            now = secs(*m.group(1, 2, 3))
            steal.append((now, int(f[2])))
            continue
        k, r = KSWAPD.search(line), RECLAIM.match(line)
        if now is not None and k and float(k.group(1)) > 0:
            kswapd.append((now, f"kswapd0 busy {k.group(1)} % of a CPU"))
        elif now is not None and r and int(r.group(1)) > 0:
            kswapd.append((now, f"kswapd scanned {r.group(1)} pages"))
    return steal, kswapd


def first_text_latencies(journal, until):
    """Seconds from each utterance's press to its first preedit or commit."""
    out, press = [], None
    for line in journal:
        m = CLOCK.match(line)
        hit = FIRST_TEXT.search(line) if m and "myna.myna[" in line else None
        if not hit:
            continue
        t = secs(*m.group(1, 2, 3))
        if after(t, until) < -SKEW:
            break
        if hit.group(0).startswith("ctrl"):
            press = t
        elif press is not None:
            out.append(after(press, t))
            press = None
    return out


def starved(fails, journal, cpu):
    """(starved, note) for the dictation that failed first: what the guest's
    steal, kswapd and first-text latency were in the minute before it. A note
    only; the CI guests are this loaded on green runs too, so it proves
    nothing about the failure (see the Handoff of e2e-empty-transcript-on-loaded-runner)."""
    root_t, root = fails[0]
    if not DICTATION.search(root):
        return False, None
    steal, kswapd = pressure(cpu)
    near = [(t, v) for t, v in steal if -SKEW <= after(t, root_t) <= STARVE_WINDOW]
    over = [v for _, v in near if v >= STARVE_STEAL]
    swap = [
        f"{clock(t)} {what}" for t, what in kswapd if -SKEW <= after(t, root_t) <= STARVE_WINDOW
    ]
    if len(over) < STARVE_SECS and not swap:
        return False, None
    peak = max((v for _, v in near), default=0)
    parts = [f"steal {peak} % at peak, {len(over)} s of {len(near)} over {STARVE_STEAL} %"]
    parts += swap[:3] or ["no kswapd"]
    lat = first_text_latencies(journal, root_t)
    if len(lat) >= 3:
        rest = sorted(lat)[:-1]
        parts.append(
            f"slowest first text {max(lat):.1f} s, the others a median {rest[len(rest) // 2]:.1f} s"
        )
    return True, f"note: guest starved before {clock(root_t)}: " + "; ".join(parts)


def clock(t):
    return f"{int(t // 3600) % 24:02d}:{int(t % 3600 // 60):02d}:{t % 60:04.1f}"


def classify(suite_log, journal, cpu, stalls, suite=None, tag=None):
    """(inconclusive, reason, record) for a suite attempt that failed."""
    events = suite_events(attempt_of(suite_log, suite))
    fails = [(t, x) for t, x in events if x.startswith("FAIL:")]
    others = [
        x
        for _, x in events
        if not x.startswith(("PASS:", "FAIL:", "==", "-- ", "[timing]", "suite had failures", NOTE))
        and not JOURNAL.search(x)
        and not DRIVER_STEP.match(x)
        and not MESA_WARNING.match(x)
        and OTHER.search(x)
    ]
    lost = losses(journal)
    signs = evidence(journal, cpu, stalls)
    record = {
        "tag": tag,
        "suite": suite,
        "fails": [x for _, x in fails],
        "losses": [clock(t) for t in lost],
        "evidence": [],
    }

    def verdict(ok, reason):
        record["inconclusive"], record["reason"] = ok, reason
        return ok, reason, record

    if not fails:
        return verdict(False, "no assertion failed; the suite broke some other way")
    if others:
        return verdict(False, f"a failure that is not an assertion: {others[0]}")
    explained = set()
    for t, text in fails:
        before = [t0 for t0 in lost if -SKEW <= after(t0, t) <= WINDOW]
        if not before:
            hot, note = starved(fails, journal, cpu)
            if hot:
                record["notes"] = [note]
            return verdict(False, f"{text!r} at {clock(t)} follows no lost audio")
        explained.update(before)
    for t0 in sorted(explained):
        hit = [(t, what) for t, what in signs if apart(t, t0) <= SLACK]
        if not hit:
            return verdict(
                False,
                f"audio lost at {clock(t0)} with no sign the host stopped the guest",
            )
        record["evidence"].append(
            {"loss": clock(t0), "signs": [f"{clock(t)} {what}" for t, what in hit]}
        )
    return verdict(
        True,
        f"{len(fails)} FAIL line(s), all after audio lost while the host stopped the guest",
    )


def label(e):
    return f"loss {e['loss']}" if "loss" in e else f"starved before FAIL at {e['starved']}"


def cmd_classify(a):
    ok, reason, record = classify(
        read(a.suite_log), read(a.journal), read(a.cpu), read(a.stalls), a.suite, a.tag
    )
    print(f"{'INCONCLUSIVE' if ok else 'FAIL'}: {reason}")
    for note in record.get("notes", []):
        print(note)
    for e in record["evidence"]:
        print(f"  {label(e)}: " + "; ".join(e["signs"]))
    if a.json:
        Path(a.json).write_text(json.dumps(record, indent=1) + "\n")
    return 0 if ok else 1


def records(root):
    out = {}
    for f in sorted(Path(root).rglob("*.json")):
        try:
            r = json.loads(f.read_text())
        except ValueError:
            continue
        if isinstance(r, dict) and "suite" in r and "tag" in r:
            out[(r["tag"], r["suite"])] = r
    return out


def cmd_result(a):
    now = records(a.current)
    past = [records(d) for d in a.previous]
    for (tag, suite), r in sorted(now.items()):
        print(f"::warning title=INCONCLUSIVE e2e {tag} {suite}::{r['reason']}")
    streaks = [
        k
        for k in sorted(now)
        if len(past) >= a.nights - 1 and all(k in p for p in past[: a.nights - 1])
    ]
    lines = ["### Inconclusive e2e suites", ""]
    if not now:
        lines.append("None.")
    for (tag, suite), r in sorted(now.items()):
        lines.append(f"- {tag} `{suite}`: INCONCLUSIVE, neither passed nor failed. {r['reason']}")
        lines += [f"  - {label(e)}: {'; '.join(e['signs'])}" for e in r.get("evidence", [])]
    for tag, suite in streaks:
        lines.append(f"- FAILED: {tag} `{suite}` was inconclusive on {a.nights} nights running")
        print(f"::error title=e2e {tag} {suite}::inconclusive on {a.nights} nights running")
    text = "\n".join(lines) + "\n"
    if a.summary == "-":
        sys.stderr.write(text)
    else:
        with open(a.summary, "a") as f:
            f.write(text)
    return 1 if streaks else 0


def main():
    p = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    sub = p.add_subparsers(dest="cmd", required=True)
    c = sub.add_parser("classify")
    for name in ("suite-log", "journal", "cpu", "stalls"):
        c.add_argument(f"--{name}", required=True)
    c.add_argument("--suite")
    c.add_argument("--tag")
    c.add_argument("--json")
    r = sub.add_parser("result")
    r.add_argument("current")
    r.add_argument(
        "--previous",
        action="append",
        default=[],
        help="a previous night's records, newest first",
    )
    r.add_argument("--nights", type=int, default=3)
    r.add_argument("--summary", default="-", help="file to append the markdown list to")
    a = p.parse_args()
    return cmd_classify(a) if a.cmd == "classify" else cmd_result(a)


if __name__ == "__main__":
    sys.exit(main())
