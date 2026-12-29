#!/usr/bin/env python3
"""Generate the offline sources of the Flatpak manifest from the lock files.

    flatpak/sources.py            rewrite the three generated lists
    flatpak/sources.py --check    exit 1 if one is out of date

`cargo-sources.json` is one archive per crate in client/Cargo.lock (pinned by
the lock's checksum) plus the config that makes cargo read them as a vendored
directory. `python-FAMILY-sources.json` is one wheel per package in an engine's
environment (`uv export` of server/uv.lock for Python 3.13), the file of the
lock that is compatible with CPython 3.13 on x86-64 glibc, pinned by the lock's
hash. `model-ARTIFACT-sources.json` is the registry's pin of an engine's model. Regenerating needs `uv`; building needs nothing from the network but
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
# The engine families the Flatpak ships as extensions: the server extra whose
# wheels the engine needs, and the registry artifact its model is.
ENGINES = {"parakeet": "model-parakeet-int8", "whisper": "model-tiny-ct2"}
# A model made at build time: the script the build runs on the downloaded files
# and its own locked wheels, which the build installs offline.
TOOLS = {"model-parakeet-int8": "dev/parakeet/externalize_encoder.py"}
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


def python_sources(family: str) -> list[dict]:
    selection = ["--no-emit-project", "--extra", family, "--project", str(ROOT / "server")]
    return wheel_sources(selection, ROOT / "server/uv.lock", "wheels")


def tool_sources(script: str) -> list[dict]:
    """The wheels of a uv script's own lock."""
    return wheel_sources(["--script", str(ROOT / script)], ROOT / f"{script}.lock", "tool-wheels")


def wheel_sources(selection: list[str], lockfile: Path, dest: str) -> list[dict]:
    export = subprocess.run(
        [
            "uv", "export", "--frozen", "--no-dev", "--no-header", "--no-annotate",
            *selection, "--python", f"{PYTHON[0]}.{PYTHON[1]}", "--format", "requirements-txt",
        ],
        check=True, capture_output=True, text=True,
    ).stdout
    # Entries with `name==version \` and `--hash=sha256:...` continuation lines.
    pinned: dict[str, tuple[str, set[str]]] = {}
    for block in re.split(r"\n(?=\S)", export.replace(" \\\n", " ")):
        match = re.match(r"([A-Za-z0-9_.\-]+)==(\S+)", block)
        if match:
            pinned[match[1].lower()] = (match[2], set(re.findall(r"--hash=sha256:([0-9a-f]{64})", block)))
    lock = tomllib.loads(lockfile.read_text())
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
            raise SystemExit(f"{name}=={version}: no wheel for CPython {PYTHON} on x86-64 glibc in {lockfile.name}")
        _, filename, wheel = best
        sources.append(
            {"type": "file", "url": wheel["url"], "sha256": wheel["hash"].removeprefix("sha256:"), "dest": dest}
        )
    return sources


def model_sources(artifact_id: str) -> list[dict]:
    """The registry's artifact of a model: its archive, or the files at its pinned URL."""
    registry = json.loads((ROOT / "server/src/myna/models/data/speech.json").read_text())
    artifact = next(a for a in registry["artifacts"] if a["id"] == artifact_id)
    if "archive" in artifact:
        archive = artifact["archive"]
        return [
            {
                "type": "archive",
                "archive-type": "zip",
                "url": archive["url"],
                "sha256": archive["sha256"],
                "strip-components": 1,
                "dest": "model",
            }
        ]
    return [
        {"type": "file", "url": artifact["base_url"] + f["name"], "sha256": f["sha256"], "dest": "model"}
        for f in artifact["files"]
    ]


def artifact_sources(artifact_id: str) -> list[dict]:
    """Everything a model extension's build fetches: the model, then the wheels of
    the script it runs on the files."""
    tool = tool_sources(TOOLS[artifact_id]) if artifact_id in TOOLS else []
    return model_sources(artifact_id) + tool


def render(sources: list[dict]) -> str:
    return json.dumps(sources, indent=2) + "\n"


def main() -> int:
    files = {HERE / "cargo-sources.json": render(cargo_sources())}
    for family, artifact in ENGINES.items():
        files[HERE / f"python-{family}-sources.json"] = render(python_sources(family))
        files[HERE / f"{artifact}-sources.json"] = render(artifact_sources(artifact))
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
