"""Name what else runs on the box while the nightly measures.

    foreign_load.py OWN_PID OUT

Every 2 s, append one line to OUT for each process outside OWN_PID's tree
that used 10% or more of a core, whatever its nice value, and for each
myna process outside it that is not an installed snap, busy or not. An empty OUT means a quiet box.
"""

import os
import re
import sys
import time
from pathlib import Path

BUSY_PERCENT = 10.0
INTERVAL_S = 2.0
TICKS = os.sysconf("SC_CLK_TCK")
# Session helpers that daemonize out of the gate's tree.
HELPERS = re.compile(r"^(pipewire|wireplumber|ibus|dbus|Xvfb|gtk)")


def snapshot(proc="/proc"):
    """pid -> (ppid, cpu ticks, argv) for every readable process."""
    seen = {}
    for entry in Path(proc).iterdir():
        if not entry.name.isdigit():
            continue
        try:
            stat = (entry / "stat").read_text()
            argv = (entry / "cmdline").read_bytes().split(b"\0")
        except OSError:
            continue
        rest = stat.rsplit(") ", 1)[1].split()
        args = [a.decode(errors="replace") for a in argv if a]
        comm = stat[stat.index("(") + 1 : stat.rindex(")")]
        seen[int(entry.name)] = (
            int(rest[1]),
            int(rest[11]) + int(rest[12]),
            args or [comm],
        )
    return seen


def descendants(procs, root):
    tree = {root}
    grew = True
    while grew:
        grew = False
        for pid, (ppid, _, _) in procs.items():
            if ppid in tree and pid not in tree:
                tree.add(pid)
                grew = True
    return tree


def is_myna(args):
    if args[0].startswith("/snap/"):
        return False  # an installed snap is resident on chug by design
    names = [os.path.basename(args[0])]
    if "-m" in args[1:-1]:
        names.append(args[args.index("-m") + 1])
    return any(n.startswith("myna") for n in names)


def foreign(before, after, own, seconds):
    """Lines (cpu%, pid, command) for the processes that are not ours."""
    mine = descendants(after, own) | {os.getpid()}
    found = []
    for pid, (_, ticks, args) in after.items():
        if pid in mine:
            continue
        cpu = 100.0 * (ticks - before.get(pid, (0, ticks, args))[1]) / TICKS / seconds
        helper = HELPERS.match(os.path.basename(args[0]))
        if is_myna(args) or (cpu >= BUSY_PERCENT and not helper):
            found.append((cpu, pid, " ".join(args)))
    return sorted(found, reverse=True)


def main(own, out):
    before = snapshot()
    while True:
        time.sleep(INTERVAL_S)
        after = snapshot()
        stamp = time.strftime("%T")
        lines = [
            f"{stamp} {cpu:.0f} {pid} {cmd}"[:170]
            for cpu, pid, cmd in foreign(before, after, own, INTERVAL_S)
        ]
        if lines:
            with open(out, "a") as sink:
                sink.write("\n".join(lines) + "\n")
        before = after


if __name__ == "__main__":
    main(int(sys.argv[1]), sys.argv[2])
