#!/usr/bin/env python3
"""Every modelctl call that can prompt must say --assume-yes.

`modelctl set`, `unset`, `use-engine` and `use-model` ask "Restart ... to
apply the changes? [Y/n]" and, when stdin is closed (hooks, ssh, nohup, a
service), the beta.14 to beta.18 CLI loops on EOF at that prompt: one core
at 99% for minutes and a log that grows by megabytes a second. A closed stdin
does not help. Only `--assume-yes` stops the prompt (the other subcommands,
`prune-cache` included, have no such flag and never prompt).

Shell and YAML call sites and Python argv lists are found here. The Rust client builds its
calls in `myna-control` and `apply_plan::validate_apply` refuses at run time
any set, use-model or use-engine that does not end in `--assume-yes
--no-restart`; its tests round-trip every plan through that validator.

A call that must not pass the flag (a test of the prompt itself) says so with
`# modelctl-prompts: <why>` on its line or the line above.

    python3 dev/checks/modelctl_assume_yes.py     # lists the offending lines
"""

from __future__ import annotations

import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
PROMPTING = ("set", "unset", "use-engine", "use-model")
FLAG = "--assume-yes"
MARK = "modelctl-prompts:"
SKIP_SUFFIX = {".md", ".po", ".pot", ".png", ".jpg", ".svg", ".lock", ".json", ".wav", ".ogg"}
SKIP_PREFIX = ("specs/", "docs/")
# Files that name the verbs by design: this gate and its test.
SELF = ("dev/checks/modelctl_assume_yes.py", "dev/checks/test_modelctl_assume_yes.py")

# A shell word that is a modelctl: the bare name, the variables the scripts
# keep it in, or a snap's own command (`myna-whisper.whisper`).
_WORD = r"""(?:modelctl|"?\$\{?(?:MODELCTL|cmd|CLI|cli|modelctl)\}?"?|myna-[a-z]+\.[a-z]+)"""
SHELL_CALL = re.compile(rf"(?<![\w./-]){_WORD}\s+(?:--?[\w-]+\s+)*({'|'.join(PROMPTING)})(?![\w-])")
# A Python argv list naming the verb, such as cli then "use-engine" then name.
PY_LIST = re.compile(
    r"\[(?:[^\[\]]|\[[^\]]*\])*?[\"'](use-engine|use-model|unset)[\"'](?:[^\[\]]|\[[^\]]*\])*?\]",
    re.S,
)
PY_SET = re.compile(r"\[[^\[\]]*\b(?:cli|modelctl)[\w.]*,\s*[\"']set[\"'][^\[\]]*\]", re.S)


def tracked() -> list[str]:
    out = subprocess.run(  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
        ["git", "-C", str(ROOT), "ls-files"],  # noqa: S607 - PATH tool; approval in lint-suppressions.toml
        capture_output=True,
        text=True,
        check=True,
    ).stdout
    return out.splitlines()


def is_test(path: str) -> bool:
    name = Path(path).name
    return "/tests/" in f"/{path}" or name.startswith("test_") or name.endswith("_tests.rs")


def joined(lines: list[str]) -> list[tuple[int, str]]:
    """Logical lines: a trailing backslash joins the next line (line number of the first)."""
    out, i = [], 0
    while i < len(lines):
        start, text = i + 1, lines[i]
        while text.rstrip().endswith("\\") and i + 1 < len(lines):
            i += 1
            text = text.rstrip()[:-1] + " " + lines[i].strip()
        out.append((start, text))
        i += 1
    return out


def scan(path: str, text: str) -> list[tuple[int, str]]:
    """(line, text) of each prompting call in ``text`` that lacks the flag."""
    lines = text.splitlines()
    found: list[tuple[int, str]] = []

    def exempt(number: int) -> bool:
        here = lines[number - 1] if number <= len(lines) else ""
        before = lines[number - 2] if number >= 2 else ""
        return MARK in here or MARK in before

    suffix = Path(path).suffix
    if suffix not in (".rs", ".py"):
        for number, line in joined(lines):
            if line.lstrip().startswith("#") or FLAG in line:
                continue
            # A `${VAR:?hint}` message tells a person at a terminal what to type.
            if SHELL_CALL.search(re.sub(r"\$\{[^}]*\}", "", line)) and not exempt(number):
                found.append((number, line.strip()))
    if suffix == ".py" and not is_test(path):
        for pattern in (PY_LIST, PY_SET):
            for match in pattern.finditer(text):
                if FLAG in match.group(0):
                    continue
                number = text.count("\n", 0, match.start()) + 1
                if not exempt(number):
                    found.append((number, " ".join(match.group(0).split())))
    return found


def scan_tree(paths: list[str] | None = None) -> list[tuple[str, int, str]]:
    hits = []
    for path in paths if paths is not None else tracked():
        if path in SELF or Path(path).suffix in SKIP_SUFFIX or path.startswith(SKIP_PREFIX):
            continue
        try:
            text = (ROOT / path).read_text(encoding="utf-8")
        except (UnicodeDecodeError, OSError):
            continue
        hits += [(path, n, line) for n, line in scan(path, text)]
    return hits


def main() -> int:
    hits = scan_tree()
    for path, number, line in hits:
        sys.stdout.write(f"{path}:{number}: modelctl call without {FLAG}: {line}\n")
    return 1 if hits else 0


if __name__ == "__main__":
    sys.exit(main())
