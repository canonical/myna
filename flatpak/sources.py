#!/usr/bin/env python3
"""Generate the offline sources of the Flatpak manifest from the lock files.

    flatpak/sources.py            rewrite cargo-sources.json and python-sources.json
    flatpak/sources.py --check    exit 1 if either file is out of date

`cargo-sources.json` is one archive per crate in client/Cargo.lock (pinned by
the lock's checksum) plus the config that makes cargo read them as a vendored
directory. `python-sources.json` is one wheel per package in the Parakeet
environment (`uv export` of server/uv.lock for Python 3.13), the file of the
lock that is compatible with CPython 3.13 on x86-64 glibc, pinned by the lock's
hash. Regenerating needs `uv`; building needs nothing from the network but
these URLs.
"""

import json
import re
import subprocess
import sys
import tomllib
from pathlib import Path

from packaging.tags import Tag, compatible_tags, cpython_tags
from packaging.utils import parse_wheel_filename

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent
CRATES = "https://static.crates.io/crates/{name}/{name}-{version}.crate"
VENDOR_CONFIG = """[source.crates-io]
replace-with = "vendored-sources"

[source.vendored-sources]
directory = "cargo/vendor"
"""
PLATFORMS = ["manylinux_2_28_x86_64", "manylinux_2_17_x86_64", "manylinux2014_x86_64", "linux_x86_64"]
# The family the app ships; the others are more wheels and a model each.
FAMILY = "parakeet"
PYTHON = (3, 13)


def cargo_sources() -> list[dict]:
    lock = tomllib.loads((ROOT / "client/Cargo.lock").read_text())
    sources: list[dict] = []
    for package in sorted(lock["package"], key=lambda p: (p["name"], p["version"])):
        source = package.get("source", "")
        if not source:
            continue  # a workspace member
        if source != "registry+https://github.com/rust-lang/crates.io-index":
            raise SystemExit(f"{package['name']}: only crates.io sources are supported, not {source}")
        name, version, checksum = package["name"], package["version"], package["checksum"]
        dest = f"cargo/vendor/{name}-{version}"
        sources.append(
            {
                "type": "archive",
                "archive-type": "tar-gzip",
                "url": CRATES.format(name=name, version=version),
                "sha256": checksum,
                "strip-components": 1,
                "dest": dest,
            }
        )
        sources.append(
            {
                "type": "inline",
                "contents": json.dumps({"package": checksum, "files": {}}),
                "dest": dest,
                "dest-filename": ".cargo-checksum.json",
            }
        )
    sources.append({"type": "inline", "contents": VENDOR_CONFIG, "dest": "cargo", "dest-filename": "config.toml"})
    return sources


def tags() -> list[Tag]:
    wanted = list(cpython_tags(PYTHON, abis=[f"cp{PYTHON[0]}{PYTHON[1]}", "abi3"], platforms=PLATFORMS))
    return wanted + list(compatible_tags(PYTHON, platforms=PLATFORMS))


def python_sources() -> list[dict]:
    export = subprocess.run(
        [
            "uv", "export", "--frozen", "--no-dev", "--no-emit-project", "--no-header", "--no-annotate",
            "--extra", FAMILY, "--python", f"{PYTHON[0]}.{PYTHON[1]}", "--project", str(ROOT / "server"),
            "--format", "requirements-txt",
        ],
        check=True, capture_output=True, text=True,
    ).stdout
    # Entries with `name==version \` and `--hash=sha256:...` continuation lines.
    pinned: dict[str, tuple[str, set[str]]] = {}
    for block in re.split(r"\n(?=\S)", export.replace(" \\\n", " ")):
        match = re.match(r"([A-Za-z0-9_.\-]+)==(\S+)", block)
        if match:
            pinned[match[1].lower()] = (match[2], set(re.findall(r"--hash=sha256:([0-9a-f]{64})", block)))
    lock = tomllib.loads((ROOT / "server/uv.lock").read_text())
    by_name = {(p["name"], p["version"]): p for p in lock["package"]}
    order = {tag: i for i, tag in enumerate(tags())}
    sources: list[dict] = []
    for name, (version, hashes) in sorted(pinned.items()):
        best = None
        for wheel in by_name[(name, version)].get("wheels", []):
            filename = wheel["url"].rsplit("/", 1)[1]
            _, _, _, wheel_tags = parse_wheel_filename(filename)
            rank = min((order[t] for t in wheel_tags if t in order), default=None)
            if rank is not None and wheel["hash"].removeprefix("sha256:") in hashes and (best is None or rank < best[0]):
                best = (rank, filename, wheel)
        if best is None:
            raise SystemExit(f"{name}=={version}: no wheel for CPython {PYTHON} on x86-64 glibc in server/uv.lock")
        _, filename, wheel = best
        sources.append(
            {"type": "file", "url": wheel["url"], "sha256": wheel["hash"].removeprefix("sha256:"), "dest": "wheels"}
        )
    return sources


def render(sources: list[dict]) -> str:
    return json.dumps(sources, indent=2) + "\n"


def main() -> int:
    files = {
        HERE / "cargo-sources.json": render(cargo_sources()),
        HERE / "python-sources.json": render(python_sources()),
    }
    if "--check" in sys.argv:
        stale = [path.name for path, text in files.items() if not path.exists() or path.read_text() != text]
        for name in stale:
            print(f"flatpak/{name} is out of date: run flatpak/sources.py", file=sys.stderr)
        return 1 if stale else 0
    for path, text in files.items():
        path.write_text(text)
        print(f"wrote {path.relative_to(ROOT)}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
