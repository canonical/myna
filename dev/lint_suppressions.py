#!/usr/bin/env python3
"""Fail when a guarded Rust or Python lint is suppressed without an issue (#123) or an
approved entry in dev/lint-suppressions.toml.

Modeled on warty-whisperer's tools/checks/lint-suppressions (CHK-10).
"""

from __future__ import annotations

import dataclasses
import fnmatch
import io
import re
import sys
import tokenize
import tomllib
from pathlib import Path

ISSUE = re.compile(r"#\d+")


@dataclasses.dataclass(frozen=True)
class Suppression:
    line: int
    lints: tuple[str, ...]
    reason: str


def _skip_string(text: str, i: int) -> int:
    if text[i] == "r":
        m = re.match(r'r(#*)"', text[i:])
        if m:
            end = text.find('"' + m.group(1), i + len(m.group(0)))
            return len(text) if end < 0 else end + 1 + len(m.group(1))
    i += 1
    while i < len(text) and text[i] != '"':
        i += 2 if text[i] == "\\" else 1
    return i + 1


def _balanced(text: str, start: int, open_c: str, close_c: str) -> int:
    depth = 0
    i = start
    while i < len(text):
        c = text[i]
        if c == '"' or (c == "r" and re.match(r'r#*"', text[i:])):
            i = _skip_string(text, i)
            continue
        if c == open_c:
            depth += 1
        elif c == close_c:
            depth -= 1
            if depth == 0:
                return i
        i += 1
    return len(text) - 1


def _split_top(text: str) -> list[str]:
    parts: list[str] = []
    depth = 0
    cur: list[str] = []
    i = 0
    while i < len(text):
        c = text[i]
        if c == '"':
            j = _skip_string(text, i)
            cur.append(text[i:j])
            i = j
            continue
        if c in "([":
            depth += 1
        elif c in ")]":
            depth -= 1
        if c == "," and depth == 0:
            parts.append("".join(cur).strip())
            cur = []
        else:
            cur.append(c)
        i += 1
    tail = "".join(cur).strip()
    if tail:
        parts.append(tail)
    return parts


def _attribute_suppressions(body: str):
    for m in re.finditer(r"\b(allow|expect|cfg_attr)\s*\(", body):
        if m.group(1) == "cfg_attr":
            continue
        open_at = m.end() - 1
        close_at = _balanced(body, open_at, "(", ")")
        lints: list[str] = []
        reason = ""
        for part in _split_top(body[open_at + 1 : close_at]):
            r = re.match(r'reason\s*=\s*(r?#*".*)', part, re.S)
            if r:
                reason = r.group(1)
            else:
                lints.append(re.sub(r"\s+", "", part))
        yield tuple(lints), reason


def parse_rust(text: str) -> list[Suppression]:
    """Return every #[allow(...)] / #[expect(...)] suppression in Rust source."""
    found: list[Suppression] = []
    for m in re.finditer(r"#!?\[", text):
        before = text[text.rfind("\n", 0, m.start()) + 1 : m.start()]
        if "//" in before:
            continue
        close_at = _balanced(text, m.end() - 1, "[", "]")
        line = text.count("\n", 0, m.start()) + 1
        for lints, reason in _attribute_suppressions(text[m.end() : close_at]):
            found.append(Suppression(line, lints, reason))
    return found


def parse_python(text: str) -> list[Suppression]:
    """Audit actual comment tokens, never strings containing suppression examples.

    Ruff codes may be guarded by family (S) or individually (S310). Type-ignore
    codes use the type: namespace so they cannot collide with Ruff rules.
    """
    found: list[Suppression] = []
    for token in tokenize.generate_tokens(io.StringIO(text).readline):
        if token.type != tokenize.COMMENT:
            continue
        comment = token.string
        noqa = re.search(
            r"#\s*(?i:(?:(?:ruff|flake8):\s*)?noqa)\b"
            r"(?:\s*:\s*([A-Za-z]+\d+(?:[\s,]*[A-Z]+\d+|\s*,\s*[A-Za-z]+\d+)*))?",
            comment,
        )
        ignore = re.search(r"#\s*type:\s*ignore\b(?:\[([^\]]+)\])?", comment)
        if noqa:
            codes = tuple(re.findall(r"[A-Z]+\d+", noqa[1].upper())) if noqa[1] else ("*",)
            found.append(Suppression(token.start[0], codes, comment[noqa.end() :]))
        if ignore:
            codes = (
                tuple(f"type:{c.strip()}" for c in ignore[1].split(","))
                if ignore[1]
                else ("type:*",)
            )
            found.append(Suppression(token.start[0], codes, comment[ignore.end() :]))
    return found


def _guarded(lint: str, selected: set[str]) -> bool:
    return any(
        lint == guard
        or (guard == "type:*" and lint.startswith("type:"))
        or (guard.isalpha() and lint.startswith(guard) and lint[len(guard) :].isdigit())
        for guard in selected
    )


def glob_match(pattern: str, path: str) -> bool:
    """Match a POSIX path against a glob supporting **."""
    if "**" not in pattern:
        return fnmatch.fnmatch(path, pattern)
    parts = [
        re.escape(p).replace(r"\*", "[^/]*").replace(r"\?", "[^/]") for p in pattern.split("**")
    ]
    regex = "^" + ".*".join(parts) + "$"
    return re.match(regex, path) is not None


def unapproved(
    found: list[Suppression],
    selected: set[str],
    approved: set[str] | None = None,
) -> list[tuple[Suppression, list[str]]]:
    """Suppressions of a guarded lint that lack both an issue (#123) and approval."""
    approved = approved or set()
    bad: list[tuple[Suppression, list[str]]] = []
    for s in found:
        hit: list[str] = []
        for lint in s.lints:
            if lint in {"*", "type:*"}:
                hit.extend(
                    sorted(
                        guard
                        for guard in selected
                        if guard.startswith("type:") == (lint == "type:*")
                    )
                )
            elif _guarded(lint, selected):
                hit.append(lint)
        if not hit:
            continue
        if ISSUE.search(s.reason):
            continue
        hit = [lint for lint in hit if lint not in approved]
        if hit:
            bad.append((s, hit))
    return bad


def check_repo(root: Path, config_path: Path) -> list[str]:
    config = tomllib.loads(config_path.read_text(encoding="utf-8"))
    section = config.get("rust", {})
    selected = set(section.get("lints", []))
    exempt = section.get("exempt", [])
    approved_entries = section.get("approved", [])

    client = root / "client"
    problems: list[str] = []
    for path in sorted(client.rglob("*.rs")):
        rel = path.relative_to(root).as_posix()
        if "/target/" in rel or rel.startswith("client/target/"):
            continue
        if any(glob_match(g, rel) for g in exempt):
            continue
        approved = {a["lint"] for a in approved_entries if glob_match(a["path"], rel)}
        text = path.read_text(encoding="utf-8", errors="replace")
        for s, lints in unapproved(parse_rust(text), selected, approved):
            cfg_rel = config_path.relative_to(root).as_posix()
            problems.append(
                f"{rel}:{s.line}: suppressing {', '.join(lints)} needs an issue (#123) "
                f"in reason or an approved entry in {cfg_rel}"
            )
    section = config.get("python", {})
    selected = set(section.get("lints", []))
    approved_entries = []
    for entry in section.get("approved", []):
        why = entry.get("why", "")
        if not isinstance(why, str) or not why.strip():
            problems.append(
                f"{config_path.relative_to(root)}: Python approval for "
                f"{entry['path']} ({entry['lint']}) needs a nonempty rationale (why)"
            )
        else:
            approved_entries.append(entry)
    for directory in section.get("paths", ["server", "dev"]):
        for path in sorted((root / directory).rglob("*.py")):
            rel = path.relative_to(root).as_posix()
            if any(part in {".venv", "venv", "mutants", "__pycache__"} for part in path.parts):
                continue
            if any(glob_match(g, rel) for g in section.get("exempt", [])):
                continue
            approved = {a["lint"] for a in approved_entries if glob_match(a["path"], rel)}
            for s, lints in unapproved(
                parse_python(path.read_text(encoding="utf-8")), selected, approved
            ):
                cfg_rel = config_path.relative_to(root).as_posix()
                problems.append(
                    f"{rel}:{s.line}: suppressing {', '.join(lints)} needs an issue (#123) "
                    f"in comment or an approved entry in {cfg_rel}"
                )
    return problems


def main() -> int:
    root = Path(__file__).resolve().parent.parent
    config_path = root / "dev" / "lint-suppressions.toml"
    problems = check_repo(root, config_path)
    for line in problems:
        print(line)
    if problems:
        print(f"lint-suppressions: {len(problems)} unapproved suppression(s)", file=sys.stderr)
        return 1
    print("lint-suppressions: all guarded Rust and Python suppressions approved")
    return 0


if __name__ == "__main__":
    sys.exit(main())
