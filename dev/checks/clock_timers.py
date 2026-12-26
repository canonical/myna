#!/usr/bin/env python3
"""Fail on a runtime timer taken straight from tokio in client code.

A leap of the timer clock (a VM that was paused and thawed) makes tokio's own
timers fire early or up to the size of the leap late. `myna_clock` (sleep,
timeout, interval, Timer) holds the waits to real time, so client code outside
tests waits through it. Tests keep tokio's paused clock.
"""

import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
CLIENT = ROOT / "client"
NAMES = (
    "sleep|sleep_until|timeout|timeout_at|interval|interval_at|Sleep|Interval|MissedTickBehavior"
)
CALL = re.compile(rf"\btokio::time::({NAMES})\b")
USE = re.compile(r"\buse\s+tokio::time::(?:\{([^}]*)\}|(\w+))")
# The conformance kit is test code compiled into a library: it drives a backend
# under test and keeps tokio's clock, paused or real.
EXEMPT = ("client/myna-clock/", "client/myna-platform/src/conformance/")


def is_test_file(path: Path) -> bool:
    rel = path.relative_to(CLIENT)
    return (
        "tests" in rel.parts[:-1]
        or "target" in rel.parts
        or rel.name == "tests.rs"
        or rel.name.endswith("_tests.rs")
    )


def code_lines(text: str) -> list[tuple[int, str]]:
    """The lines outside `#[cfg(test)]` items, comments blanked."""
    lines = text.splitlines()
    kept = []
    skip_depth = None
    pending = False
    for number, line in enumerate(lines, 1):
        stripped = line.strip()
        if skip_depth is not None:
            skip_depth += line.count("{") - line.count("}")
            if skip_depth <= 0:
                skip_depth = None
            continue
        if stripped.startswith("#[cfg(test)]"):
            pending = True
            continue
        if pending:
            if stripped.startswith("#["):
                continue
            pending = False
            depth = line.count("{") - line.count("}")
            if "{" in line and depth > 0:
                skip_depth = depth
            continue
        if stripped.startswith("//"):
            continue
        kept.append((number, line.split("//")[0]))
    return kept


def scan(path: Path) -> list[tuple[int, str]]:
    hits = []
    for number, line in code_lines(path.read_text()):
        found = CALL.search(line)
        if found:
            hits.append((number, found.group(0)))
            continue
        used = USE.search(line)
        if used:
            names = (used.group(1) or used.group(2)).replace(" ", "").split(",")
            banned = [n for n in names if re.fullmatch(NAMES, n)]
            if banned:
                hits.append((number, f"use tokio::time::{banned[0]}"))
    return hits


def main() -> int:
    failures = []
    for path in sorted(CLIENT.rglob("*.rs")):
        rel = path.relative_to(ROOT).as_posix()
        if rel.startswith(EXEMPT) or is_test_file(path):
            continue
        failures.extend(f"{rel}:{n}: {what}" for n, what in scan(path))
    if failures:
        sys.stdout.write("\n".join(failures) + "\n")
        sys.stdout.write(
            f"\n{len(failures)} direct tokio::time timer(s): use myna_clock "
            "(sleep, timeout, interval, Timer), see client/myna-clock/src/lib.rs\n"
        )
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
