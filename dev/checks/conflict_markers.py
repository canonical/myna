#!/usr/bin/env python3
"""Fail when a tracked text file still holds a merge conflict marker.

A rebase that stops half-resolved leaves `<<<<<<<`, `|||||||` (diff3) and `>>>>>>>` lines in the
file, and a push can carry them (the e2e workflow, 2026-12-27, which only a YAML parse caught).
A bare `=======` line is also a title underline in reStructuredText and Markdown, so it counts
only in a file that holds one of the other three.
"""

import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
OPEN = re.compile(r"^(<{7}|>{7}|\|{7})( |$)")
MIDDLE = re.compile(r"^={7}$")


def findings(name: str, text: str) -> list[str]:
    lines = text.splitlines()
    marks = [(n, line) for n, line in enumerate(lines, 1) if OPEN.match(line)]
    if not marks:
        return []
    marks += [(n, line) for n, line in enumerate(lines, 1) if MIDDLE.match(line)]
    return [f"{name}:{n}: {line[:60]}" for n, line in sorted(marks)]


def tracked() -> list[str]:
    out = subprocess.run(
        ["git", "ls-files", "-z"],  # noqa: S607 - resolved from PATH; approval in lint-suppressions.toml
        cwd=ROOT,
        capture_output=True,
        check=True,
    ).stdout
    return [p for p in out.decode().split("\0") if p]


def main() -> int:
    problems: list[str] = []
    for name in tracked():
        path = ROOT / name
        if not path.is_file() or path.is_symlink():
            continue
        data = path.read_bytes()
        if b"\0" in data[:8192]:
            continue
        problems += findings(name, data.decode(errors="replace"))
    sys.stdout.write("".join(f"{problem}\n" for problem in problems))
    if problems:
        sys.stderr.write(f"{len(problems)} conflict marker line(s): resolve them\n")
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())
