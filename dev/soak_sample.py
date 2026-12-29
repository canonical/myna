"""What a soak records about a process: memory, descriptors, threads, sockets.

Read from /proc, so sampling costs the process nothing and needs no ptrace.
"""

from __future__ import annotations

import os
from pathlib import Path

PROC = Path("/proc")


def children(pid: int) -> list[int]:
    """The direct children of ``pid``, all threads' lists joined."""
    found: list[int] = []
    for task in (PROC / str(pid) / "task").glob("*"):
        try:
            found += [int(x) for x in (task / "children").read_text().split()]
        except OSError:
            continue
    return found


def descendants(root: int) -> list[int]:
    """``root`` and everything below it, root first."""
    out, todo = [], [root]
    while todo:
        pid = todo.pop(0)
        if pid in out:
            continue
        out.append(pid)
        todo += children(pid)
    return out


def ancestor_running(script: str, start: int | None = None) -> int | None:
    """The nearest ancestor of ``start`` (default: this process) whose command
    line names ``script``."""
    pid = start or os.getpid()
    while pid > 1:
        try:
            if script in (PROC / str(pid) / "cmdline").read_text():
                return pid
            stat = (PROC / str(pid) / "stat").read_text()
        except OSError:
            return None
        pid = int(stat.rsplit(")", 1)[1].split()[1])
    return None


def _status_kb(pid: int, key: str) -> int:
    for line in (PROC / str(pid) / "status").read_text().splitlines():
        if line.startswith(key + ":"):
            return int(line.split()[1])
    return 0


def _fd_targets(pid: int) -> list[str]:
    """What each open descriptor points at; one closed while listing is skipped."""
    out = []
    for entry in (PROC / str(pid) / "fd").iterdir():
        try:
            out.append(os.readlink(entry))
        except OSError:
            continue
    return out


def sample(pid: int) -> dict | None:
    """One row for a live process, ``None`` when it is gone or unreadable."""
    try:
        comm = (PROC / str(pid) / "comm").read_text().strip()
        cmd = (
            (PROC / str(pid) / "cmdline").read_bytes().replace(b"\0", b" ").decode(errors="replace")
        )
        fds = _fd_targets(pid)
        return {
            "pid": pid,
            "comm": comm,
            "cmd": cmd.strip()[:120],
            "rss_kb": _status_kb(pid, "VmRSS"),
            "rss_anon_kb": _status_kb(pid, "RssAnon"),
            "rss_file_kb": _status_kb(pid, "RssFile"),
            "threads": _status_kb(pid, "Threads"),
            "fds": len(fds),
            "sockets": sum(1 for target in fds if target.startswith("socket:")),
        }
    except (OSError, ValueError):
        return None


def in_runtime_dir(runtime_dir: str) -> list[int]:
    """Every process of this user started with ``XDG_RUNTIME_DIR=runtime_dir``:
    the private PipeWire, WirePlumber and D-Bus of a gated session, however they
    were re-parented."""
    want = f"XDG_RUNTIME_DIR={runtime_dir}".encode()
    found = []
    for entry in PROC.iterdir():
        if not entry.name.isdigit():
            continue
        try:
            if want in (entry / "environ").read_bytes().split(b"\0"):
                found.append(int(entry.name))
        except OSError:
            continue
    return found


def sample_all(roots: list[int], runtime_dir: str | None = None) -> list[dict]:
    pids: list[int] = []
    for root in roots:
        pids += [p for p in descendants(root) if p not in pids]
    if runtime_dir:
        pids += [p for p in in_runtime_dir(runtime_dir) if p not in pids]
    return [row for pid in pids if (row := sample(pid))]
