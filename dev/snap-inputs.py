#!/usr/bin/env python3
"""Print a digest of everything a text snap is built from.

    dev/snap-inputs.py <text|translation>

Two checkouts with the same digest build the same snap, so snaps.yml
releases the revision the store already has instead of building and
uploading again (a revision carries every component, 115 for translation).
It covers the snap's directory, the workspace crates the daemon is built
from (myna-text and the path dependencies it pulls in), the lockfiles and
toolchain, the staging scripts and the workflow itself. It reads git's blob
ids, so it needs a checkout and never opens a file.
"""

from __future__ import annotations

import hashlib
import os
import subprocess
import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
DAEMON = "client/myna-text"


def crate_closure(crate: str) -> list[str]:
    """The crate's directory and those of its path dependencies, recursively."""
    seen: list[str] = []
    todo = [crate]
    while todo:
        directory = todo.pop()
        if directory in seen:
            continue
        seen.append(directory)
        manifest = tomllib.loads((ROOT / directory / "Cargo.toml").read_text(encoding="utf-8"))
        tables = [
            manifest.get(key, {})
            for key in ("dependencies", "dev-dependencies", "build-dependencies")
        ]
        for table in tables:
            for spec in table.values():
                if isinstance(spec, dict) and "path" in spec:
                    todo.append(os.path.normpath(Path(directory) / spec["path"]))
    return sorted(seen)


def main() -> int:
    if len(sys.argv) != 2 or sys.argv[1] not in ("text", "translation"):
        print(__doc__, file=sys.stderr)
        return 2
    snap = sys.argv[1]
    paths = [
        f"{snap}-snap",
        *crate_closure(DAEMON),
        "client/Cargo.toml",
        "client/Cargo.lock",
        "client/rust-toolchain.toml",
        "LICENSE",
        "NOTICE",
        "dev/stage-licenses.sh",
        "dev/stage-version.sh",
        "dev/stage-models.py",
        "dev/sync-components.py",
        ".github/workflows/snaps.yml",
    ]
    if snap == "text":
        paths.append("server/uv.lock")
    listing = subprocess.run(
        ["git", "-C", str(ROOT), "ls-files", "-s", "--", *paths],
        check=True,
        capture_output=True,
        text=True,
    ).stdout
    if not listing:
        sys.exit("snap-inputs: git lists none of the inputs")
    print(hashlib.sha256(listing.encode()).hexdigest())
    return 0


if __name__ == "__main__":
    sys.exit(main())
