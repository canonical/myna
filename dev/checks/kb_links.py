#!/usr/bin/env python3
"""Fail on a file path that AGENTS.md or a .kb/ document names and the tree lacks.

A path is a markdown link target or a backticked token that has a directory
separator or a known file extension. It resolves when a tracked file or
directory is that path from the repository root, or ends in it (`lease.rs`,
`inject/lease.rs`): the documents name files by their tail. Globs,
placeholders, URLs and absolute or home paths are not paths of the tree and
are skipped. Fenced blocks are skipped.
"""

import posixpath
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
EXTENSIONS = (
    "rs",
    "py",
    "sh",
    "md",
    "toml",
    "yaml",
    "yml",
    "json",
    "js",
    "c",
    "xml",
    "in",
    "ui",
    "css",
    "po",
    "pot",
    "lock",
    "txt",
    "tsv",
)
LINK = re.compile(r"\[[^\]]*\]\(([^)\s]+)\)")
TICKED = re.compile(r"`([^`\n]+)`")
# Paths the documents name that are never tracked: the example in the KB
# rules, what a run or an install writes, and a directory that exists only as
# a heading for a family of files.
NOT_TRACKED = (
    ".kb/special-relativity.md",
    "history-audio/",
    "classified.txt",
    "coredumpctl-info.txt",
    "config.json",
    "libexec/myna-config/",
    "benches/",
    "examples/",
    "bin/",
    "components/",
    ".pot",
    "version/version.metainfo.xml",
    "run-e2e.sh",
    "harness.md",
)
RUN_OUTPUT = ("out/", ".run/", "shots/", "PREFIX/", "tests/fixtures/vN")
SKIP_CHARS = set("*<>{}$|=()[]\\,;!?\"'")


def tracked(root: Path) -> list[str]:
    out = subprocess.run(
        ["git", "ls-files", "-z"],  # noqa: S607 - resolved from PATH; approval in lint-suppressions.toml
        cwd=root,
        capture_output=True,
        check=True,
    ).stdout.decode()
    return [n for n in out.split("\0") if n]


def documents(names: list[str]) -> list[str]:
    return [
        n for n in names if n.endswith(".md") and (n.endswith("AGENTS.md") or "/.kb/" in f"/{n}")
    ]


def candidate(token: str) -> str | None:
    token = token.strip()
    if not token or " " in token or token.startswith(("http:", "https:", "mailto:", "#")):
        return None
    if token.startswith(("/", "~", "-", ".workshop/..")) or SKIP_CHARS & set(token):
        return None
    token = token.split("#", 1)[0]
    token = re.sub(r":\d+(-\d+)?$", "", token)
    if not token or token.endswith(":"):
        return None
    if token in NOT_TRACKED or token.startswith(RUN_OUTPUT) or token.startswith("..."):
        return None
    name = token.rstrip("/")
    has_ext = "." in name.rsplit("/", 1)[-1] and name.rsplit(".", 1)[-1] in EXTENSIONS
    if "/" not in token and not has_ext:
        return None
    if "/" in token and not has_ext and not token.endswith("/"):
        return None
    return name


def resolves(index: set[str], doc: str, name: str) -> bool:
    """Whether a tracked file or directory is `name`, or ends in it."""
    if name.startswith("../") or name.startswith("./"):
        joined = posixpath.normpath(posixpath.join(posixpath.dirname(doc), name))
        return joined in index or any(path.startswith(joined + "/") for path in index)
    return name in index or any(
        path == name
        or path.endswith("/" + name)
        or path.startswith(name + "/")
        or ("/" + name + "/") in path
        for path in index
    )


def scan(index: set[str], rel: str, doc: Path) -> list[tuple[int, str]]:
    bad = []
    in_fence = False
    for number, line in enumerate(doc.read_text().splitlines(), 1):
        if line.lstrip().startswith("```"):
            in_fence = not in_fence
            continue
        if in_fence:
            continue
        tokens = LINK.findall(line) + TICKED.findall(line)
        for token in tokens:
            name = candidate(token)
            if name is not None and not resolves(index, rel, name):
                bad.append((number, token))
    return bad


def main() -> int:
    names = tracked(ROOT)
    index = set(names)
    failed = 0
    for doc in documents(names):
        for number, token in scan(index, doc, ROOT / doc):
            sys.stderr.write(f"{doc}:{number}: `{token}` is not in the tree\n")
            failed += 1
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
