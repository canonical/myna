#!/usr/bin/env python3
"""Fail when the Settings deb's source package lacks a crate its members need.

myna-config-deb/build-source.sh cuts a workspace out of client/: the crates it
archives and the `members` it writes. cargo reads the manifest of every path
dependency, optional and dev ones included, so a member that gains a path
dependency the script does not stage fails `cargo metadata` on every series
(myna-clock, run 51938932861). This reads the script and the manifests and
names each crate that is missing.
"""

import re
import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "myna-config-deb" / "build-source.sh"
SECTIONS = ("dependencies", "dev-dependencies", "build-dependencies")


def staged(script: str) -> tuple[set[str], set[str]]:
    """The crates the script archives, and the workspace members it writes."""
    archive = re.search(r"git -C \"\$root\" archive HEAD (client/[^\n]*?)(?: \\\n|$)", script)
    members = re.search(r"^members='members = \[([^\]]*)\]'", script, re.MULTILINE)
    if archive is None or members is None:
        raise ValueError("build-source.sh no longer has the archive or members line")
    crates = {p.removeprefix("client/") for p in archive.group(1).split()}
    return crates, set(re.findall(r'"([^"]+)"', members.group(1)))


def path_deps(crate: str) -> set[str]:
    manifest = tomllib.loads((ROOT / "client" / crate / "Cargo.toml").read_text())
    tables = [manifest.get(s, {}) for s in SECTIONS]
    for target in manifest.get("target", {}).values():
        tables.extend(target.get(s, {}) for s in SECTIONS)
    found = set()
    for table in tables:
        for spec in table.values():
            if isinstance(spec, dict) and "path" in spec:
                name = Path(spec["path"]).name
                if spec["path"] not in (".", ""):
                    found.add(name)
    return found


def missing(script: str) -> list[str]:
    crates, members = staged(script)
    problems = [f"member {m} is not archived" for m in sorted(members - crates)]
    for member in sorted(members & crates):
        for dep in sorted(path_deps(member)):
            if dep not in crates:
                problems.append(f"{member} needs {dep}, which build-source.sh does not archive")
            elif dep not in members:
                problems.append(f"{member} needs {dep}, which is not in the staged members")
    return problems


def main() -> int:
    problems = missing(SCRIPT.read_text())
    if problems:
        sys.stdout.write("\n".join(problems) + "\n")
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
