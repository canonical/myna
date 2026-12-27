#!/usr/bin/env python3
"""Fail when daemon or settings-store code iterates the process default main context.

GIO's keyfile settings backend is not thread-safe. A backend made on a thread
with no thread-default context has its sources on the process default context,
and any thread that iterates that context runs them there, beside the thread
that owns the backend: a `get` right after a `set` then answers the old value.
The daemon opens backends on zbus threads and relies on nothing iterating the
default context, so non-test code in `myna-desktop` and `myna-settings` makes
a context of its own for every loop (`MainLoop::new(Some(&context), ..)`).

A file that must iterate it anyway is listed in default-context-allowlist.txt
with a reason; a listed file that no longer does fails, so the list shrinks.
"""

import re
import sys
from pathlib import Path

from clock_timers import code_lines, is_test_file

ROOT = Path(__file__).resolve().parents[2]
CLIENT = ROOT / "client"
SCOPE = ("client/myna-desktop/", "client/myna-settings/")
ALLOWLIST = ROOT / "dev/checks/default-context-allowlist.txt"
DEFAULT = re.compile(
    r"\bMainLoop::new\(\s*None\b"
    r"|\bMainContext::(?:default|ref_thread_default)\(\)"
    r"|\bglib::(?:idle_add|timeout_add|source::)"
)


def scan(path: Path) -> list[tuple[int, str]]:
    return [
        (number, found.group(0))
        for number, line in code_lines(path.read_text())
        if (found := DEFAULT.search(line))
    ]


def allowlist() -> dict[str, str]:
    entries = {}
    for line in ALLOWLIST.read_text().splitlines():
        line = line.strip()
        if not line or line.startswith("#"):
            continue
        path, _, reason = line.partition(" ")
        if not reason.strip():
            raise SystemExit(f"default-context: allowlist entry {path!r} has no reason")
        entries[path] = reason.strip()
    return entries


def main() -> int:
    allowed = allowlist()
    failures = []
    seen = set()
    for path in sorted(CLIENT.rglob("*.rs")):
        rel = path.relative_to(ROOT).as_posix()
        if not rel.startswith(SCOPE) or is_test_file(path):
            continue
        hits = scan(path)
        if not hits:
            continue
        seen.add(rel)
        if rel not in allowed:
            failures.extend(f"{rel}:{n}: {what}" for n, what in hits)
    stale = [f"{path} ({why})" for path, why in allowed.items() if path not in seen]
    for entry in stale:
        sys.stderr.write(f"default-context: stale allowlist entry {entry}\n")
    if failures:
        sys.stdout.write("\n".join(failures) + "\n")
        sys.stdout.write(
            f"\n{len(failures)} use(s) of the default main context: make a context of "
            "your own (MainLoop::new(Some(&context), false)), see "
            "dev/checks/default_context.py\n"
        )
    return 1 if failures or stale else 0


if __name__ == "__main__":
    sys.exit(main())
