#!/usr/bin/env python3
"""soak-sample.py OUTDIR UID SECONDS [--interval S] [--require A,B]

Run as root in the VM for the soak suite. Every INTERVAL seconds it writes
one row per watched process to OUTDIR/soak.csv and one row of the daemon's
D-Bus state to OUTDIR/soak-state.csv, until SECONDS have passed, the file
OUTDIR/soak.stop appears, or the dictation ended early. It then writes
OUTDIR/soak.done holding why it stopped (`done`, `stop` or `ended-early`).

soak.csv:       t,proc,pids,rss_kb,pss_kb,cpu_s,fds,threads
soak-state.csv: t,state,audio_peak,plain_chars,matches

A watched process is a name and a rule on /proc/PID/comm (and, for the
Python server, its argv). The pids column lists every pid the rule matched
(joined with "+"); the numbers are their sum. A pid that changes is a
restart, which soak-report.py fails. Only the standard library is used.
"""

# ruff: noqa: UP031

import argparse
import json
import os
import re
import subprocess
import sys
import time

# name -> (comm regex, argv regex or None)
WATCHED = {
    "myna-desktop": (r"myna-desktop", None),
    "myna-hud": (r"myna-hud", None),
    "myna-hud-host": (r"myna-hud-host", None),
    "server": (r"python.*", r"myna-parakeet/.*myna-server"),
    "myna-text": (r"myna-text", None),
    "pipewire": (r"pipewire", None),
    "pipewire-pulse": (r"pipewire-pulse", None),
    "wireplumber": (r"wireplumber", None),
    "ibus-daemon": (r"ibus-daemon", None),
    "gnome-shell": (r"gnome-shell", None),
}
# The words of the clip (Sister Carrie, read aloud): what a dictation of it
# types, whatever the model.
WORDS = re.compile(r"carrie|kerry|letters|devil|wrinkles|get away|brow", re.I)
TICKS = os.sysconf("SC_CLK_TCK")
HEAD = "t,proc,pids,rss_kb,pss_kb,cpu_s,fds,threads\n"
STATE_HEAD = "t,state,audio_peak,plain_chars,matches\n"


def read(path):
    try:
        with open(path, "rb") as f:
            return f.read()
    except OSError:
        return b""


def find():
    """name -> [pid, ...] for every watched process that is running."""
    found = {}
    for entry in os.listdir("/proc"):
        if not entry.isdigit():
            continue
        comm = read(f"/proc/{entry}/comm").decode(errors="replace").strip()
        if not comm:
            continue
        argv = None
        for name, (comm_re, argv_re) in WATCHED.items():
            if not re.fullmatch(comm_re, comm):
                continue
            if argv_re:
                if argv is None:
                    argv = (
                        read(f"/proc/{entry}/cmdline").replace(b"\0", b" ").decode(errors="replace")
                    )
                if not re.search(argv_re, argv):
                    continue
            found.setdefault(name, []).append(int(entry))
    return found


def measure(pid):
    """(rss_kb, pss_kb, cpu_s, fds, threads) of a pid, None if it is gone."""
    roll = read(f"/proc/{pid}/smaps_rollup").decode()
    stat = read(f"/proc/{pid}/stat").decode()
    if not roll or not stat:
        return None
    rss = int(re.search(r"^Rss:\s+(\d+)", roll, re.M).group(1))
    pss = int(re.search(r"^Pss:\s+(\d+)", roll, re.M).group(1))
    fields = stat[stat.rindex(")") + 2 :].split()
    cpu = (int(fields[11]) + int(fields[12])) / TICKS
    threads = int(fields[17])
    try:
        fds = len(os.listdir(f"/proc/{pid}/fd"))
    except OSError:
        return None
    return rss, pss, cpu, fds, threads


def dbus(uid, prop):
    env = f"DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/{uid}/bus"
    out = subprocess.run(
        [
            "runuser",
            "-u",
            "ubuntu",
            "--",
            "env",
            env,
            "gdbus",
            "call",
            "--session",
            "--dest",
            "com.canonical.Myna.Dictation",
            "--object-path",
            "/com/canonical/Myna/Dictation",
            "--method",
            "org.freedesktop.DBus.Properties.Get",
            "com.canonical.Myna.Dictation",
            prop,
        ],
        capture_output=True,
        text=True,
        timeout=5,
    ).stdout.strip()
    m = re.match(r"^\(<'?([^'>]*)'?>,\)$", out)
    return m.group(1) if m else ""


def field_text():
    try:
        with open("/home/ubuntu/myna-shot/out/field.json") as f:
            return json.load(f).get("plain", "")
    except (OSError, ValueError):
        return ""


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("outdir")
    ap.add_argument("uid")
    ap.add_argument("seconds", type=float)
    ap.add_argument("--interval", type=float, default=10.0)
    ap.add_argument("--require", default="")
    args = ap.parse_args()
    required = [n for n in args.require.split(",") if n]
    for stale in ("soak.stop", "soak.done"):
        if os.path.exists(f"{args.outdir}/{stale}"):
            os.unlink(f"{args.outdir}/{stale}")
    procs = open(f"{args.outdir}/soak.csv", "w", buffering=1)
    state = open(f"{args.outdir}/soak-state.csv", "w", buffering=1)
    procs.write(HEAD)
    state.write(STATE_HEAD)
    start = time.monotonic()
    tick = 0
    recording_seen = False
    not_recording = 0
    why = "done"
    while True:
        t = time.monotonic() - start
        found = find()
        for name, pids in sorted(found.items()):
            rows = [m for m in map(measure, pids) if m]
            if not rows:
                continue
            total = [sum(col) for col in zip(*rows, strict=True)]
            procs.write(
                "%.1f,%s,%s,%d,%d,%.2f,%d,%d\n"
                % (t, name, "+".join(map(str, sorted(pids))), *total)
            )
        for name in required:
            if name not in found:
                procs.write("%.1f,%s,,,,,,\n" % (t, name))
        st = dbus(args.uid, "State")
        peak = dbus(args.uid, "AudioPeak")
        text = field_text()
        state.write(
            "%.1f,%s,%s,%d,%d\n" % (t, st or "?", peak or "0", len(text), len(WORDS.findall(text)))
        )
        if st == "recording":
            recording_seen = True
            not_recording = 0
        elif recording_seen:
            not_recording += 1
            if not_recording >= 2:
                why = "ended-early"
                break
        if os.path.exists(f"{args.outdir}/soak.stop"):
            why = "stop"
            break
        if t >= args.seconds:
            break
        tick += 1
        delay = start + tick * args.interval - time.monotonic()
        time.sleep(max(delay, 0.5))
    with open(f"{args.outdir}/soak.done", "w") as f:
        f.write(why + "\n")


if __name__ == "__main__":
    sys.exit(main())
