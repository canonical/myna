#!/usr/bin/env python3
"""Fail when snap knowledge appears in code outside the snap adapters.

The core is packaging-agnostic (.kb/packaging-agnostic-core.md): `SNAP*`
variables, `/snap/`, `/var/snap`, `/run/snapd.socket`, `modelctl` and
`snap run` belong in `*-snap/`, `adapters/snap/` modules and files named for
snap (`snap_adapter.py`, `snapAdapter.js`, `snap_channels.rs`, their tests).
Comments and docstrings are exempt. Scope: Rust, Python and JS under
client/, server/ and extensions/; dev/, tests/ and e2e-tests/ are the
packaging and lane harnesses. Every allowlist entry names a task
(or `released-compat`: a fixture of a contract the last release wrote).
"""

import io
import re
import subprocess
import sys
import tokenize
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SCOPE = ("client/", "server/", "extensions/")
SUFFIXES = {".rs": "rust", ".py": "python", ".js": "js"}
ALLOWLIST = ROOT / "dev/checks/boundary-allowlist.txt"
FORBIDDEN = re.compile(
    r"(?<![A-Z_])SNAP_[A-Z0-9_]+|[\"']SNAP[\"']|\$\{?SNAP\b"
    r"|/snap/|/var/snap|snapd\.socket|modelctl|snap run"
)


def exempt(path: str) -> bool:
    parts = path.split("/")
    if any(p.endswith("-snap") for p in parts[:-1]):
        return True
    if "adapters/snap" in path:
        return True
    stem = Path(path).stem
    words = re.sub(r"([a-z])([A-Z])", r"\1 \2", stem).lower()
    return bool({"snap", "snapd"} & set(re.split(r"[ _.\-]+", words)))


def code_only_c_like(text: str, lang: str) -> str:
    """Keep string literals only: comments and identifiers are blanked."""
    out = []
    i, n = 0, len(text)
    raw = re.compile(r'r(#*)"') if lang == "rust" else None
    while i < n:
        c = text[i]
        two = text[i : i + 2]
        if two == "//":
            while i < n and text[i] != "\n":
                i += 1
        elif two == "/*":
            depth, i = 1, i + 2
            while i < n and depth:
                if text[i : i + 2] == "/*" and lang == "rust":
                    depth, i = depth + 1, i + 2
                elif text[i : i + 2] == "*/":
                    depth, i = depth - 1, i + 2
                else:
                    out.append("\n" if text[i] == "\n" else " ")
                    i += 1
        elif raw and (m := raw.match(text, i)) and (i == 0 or not text[i - 1].isalnum()):
            end = text.find('"' + m.group(1), m.end())
            end = n if end < 0 else end + 1 + len(m.group(1))
            out.append(text[i:end])
            i = end
        elif c in '"`' or (c == "'" and lang == "js"):
            j = i + 1
            while j < n and text[j] != c:
                j += 2 if text[j] == "\\" else 1
            out.append(text[i : j + 1])
            i = j + 1
        elif c == "'" and lang == "rust":
            m = re.match(r"'(?:\\.[^']*|[^\\'])'", text[i:])
            if m:
                out.append(m.group(0))
                i += m.end()
            else:
                out.append(" ")
                i += 1
        else:
            out.append("\n" if c == "\n" else " ")
            i += 1
    return "".join(out)


def code_only_python(text: str) -> str:
    """Keep string literals only: comments, docstrings and identifiers are blanked."""
    keep = [" " * len(line) for line in text.split("\n")]
    previous = tokenize.NEWLINE
    fstring = getattr(tokenize, "FSTRING_MIDDLE", -1)
    try:
        for tok in tokenize.generate_tokens(io.StringIO(text).readline):
            standalone = previous in {tokenize.NEWLINE, tokenize.INDENT, tokenize.DEDENT}
            if tok.type == fstring or (tok.type == tokenize.STRING and not standalone):
                for r in range(tok.start[0], tok.end[0] + 1):
                    line = text.split("\n")[r - 1]
                    a = tok.start[1] if r == tok.start[0] else 0
                    b = tok.end[1] if r == tok.end[0] else len(line)
                    keep[r - 1] = keep[r - 1][:a] + line[a:b] + keep[r - 1][b:]
            if tok.type not in {tokenize.NL, tokenize.COMMENT}:
                previous = tok.type
    except (tokenize.TokenError, IndentationError):
        return text
    return "\n".join(keep)


def scan(path: str, text: str) -> list[tuple[int, str]]:
    lang = SUFFIXES[Path(path).suffix]
    code = code_only_python(text) if lang == "python" else code_only_c_like(text, lang)
    return [
        (number, line.strip())
        for number, line in enumerate(code.split("\n"), 1)
        if FORBIDDEN.search(line)
    ]


def allowlist() -> dict[str, str]:
    entries = {}
    if ALLOWLIST.exists():
        for raw in ALLOWLIST.read_text().splitlines():
            line = raw.split("#", 1)[0].strip()
            if line:
                path, _, task = line.partition(" ")
                if not re.fullmatch(r"[a-z0-9][a-z0-9-]*", task.strip()):
                    raise SystemExit(f"boundary: allowlist entry {path!r} names no task")
                entries[path] = task.strip()
    return entries


def tracked() -> list[str]:
    out = subprocess.run(
        ["git", "ls-files", "-z", "--cached", "--others", "--exclude-standard"],  # noqa: S607 - resolved from PATH; approval in lint-suppressions.toml
        cwd=ROOT,
        capture_output=True,
        check=True,
    ).stdout
    return [p.decode() for p in out.split(b"\0") if p]


def violations(root: Path, paths: list[str]) -> dict[str, list[tuple[int, str]]]:
    found = {}
    for path in paths:
        if not path.startswith(SCOPE) or Path(path).suffix not in SUFFIXES or exempt(path):
            continue
        file = root / path
        if not file.is_file():
            continue
        if hits := scan(path, file.read_text(errors="replace")):
            found[path] = hits
    return found


def main() -> int:
    allowed = allowlist()
    found = violations(ROOT, tracked())
    bad = {p: h for p, h in found.items() if p not in allowed}
    for path, hits in bad.items():
        for number, line in hits:
            sys.stderr.write(f"{path}:{number}: snap knowledge outside a snap adapter: {line}\n")
    stale = sorted(set(allowed) - set(found))
    for path in stale:
        sys.stderr.write(f"boundary: stale allowlist entry {path} ({allowed[path]})\n")
    if bad or stale:
        sys.stderr.write(
            "boundary: move the code behind adapters/snap (or a snap-named module), "
            "or allowlist the file with a task in dev/checks/boundary-allowlist.txt\n"
        )
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
