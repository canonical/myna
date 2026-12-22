#!/usr/bin/env python3
"""Print a digest of everything a backend snap is built from.

    dev/snap-inputs.py <myna|text|translation|diarization|piper|SPEECH>

SPEECH is whisper, parakeet, funasr, nemotron or indicconformer.

Two checkouts with the same digest build the same snap, so snaps.yml
releases the revision the store already has instead of building and
uploading again (a revision carries every component: 115 for translation,
gigabytes of models for the speech backends). It covers the snap's
directory, what its staging and model scripts read, the lockfiles, the
staging scripts and the workflow itself. What those scripts read: for the
text snaps and piper, the workspace crates the daemon is built from
(myna-text or myna-piper and the path dependencies it pulls in); for the
myna snap, the same for the four programs it installs, with the crates'
tests, which no `cargo install` builds, and markdown left out, so a
test-only or docs-only commit reuses the revision; for the speech backends,
server/src, which the wheel packs. A test
(server/tests/test_snap_packaging.py) fails when a recipe or its prepare.sh
reads a repository file that is not listed. It reads git's blob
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
TEXT = ("text", "translation")
MYNA = "myna"
# The programs myna-snap/snap/snapcraft.yaml installs with `cargo install`.
MYNA_PROGRAMS = ("myna-desktop", "myna-cli", "myna-hud", "myna-captions")
# A build script of this crate reads its own tests/fixtures.
KEEPS_TESTS = ("client/myna-settings",)
DIARIZATION = "diarization"
PIPER = "piper"
# What a speech backend's model scripts read beyond its own directory.
FETCHER = ["dev/myna-models", "server/src/myna/models"]
MODEL_SCRIPTS = {
    "whisper": FETCHER,
    "parakeet": ["dev/model-pin.sh", "dev/parakeet", "dev/language-detector", *FETCHER],
    "funasr": FETCHER,
    "nemotron": ["dev/model-pin.sh", "dev/nemotron", *FETCHER],
    "indicconformer": ["dev/model-pin.sh", "dev/indicconformer", *FETCHER],
}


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


def myna_crates() -> list[str]:
    return sorted({c for program in MYNA_PROGRAMS for c in crate_closure(f"client/{program}")})


def excluded(snap: str) -> list[str]:
    """Pathspecs of what no build of <snap> reads."""
    if snap != MYNA:
        return []
    tests = [f":(exclude){c}/tests" for c in myna_crates() if c not in KEEPS_TESTS]
    return [*tests, ":(exclude,glob)client/**/*.md", ":(exclude,glob)client/**/.kb/**"]


def inputs(snap: str) -> list[str]:
    """The repository paths <snap> is built from."""
    paths = [
        f"{snap}-snap",
        "LICENSE",
        "NOTICE",
        "dev/stage-licenses.sh",
        "dev/stage-version.sh",
        "dev/version.sh",
        ".github/workflows/snaps.yml",
    ]
    if snap in TEXT:
        paths += [
            *crate_closure(DAEMON),
            "client/Cargo.toml",
            "client/Cargo.lock",
            "client/rust-toolchain.toml",
            "dev/stage-models.py",
            *FETCHER,
            "dev/sync-components.py",
            "dev/gen-translation-models.py",
        ]
        if snap == "text":
            paths += ["dev/stage-onnxruntime.sh", "server/uv.lock"]
    elif snap == MYNA:
        paths += [
            *myna_crates(),
            "client/Cargo.toml",
            "client/Cargo.lock",
            "client/rust-toolchain.toml",
            "client/*/Cargo.toml",
            "client/data",
            "client/build-support",
        ]
    elif snap == PIPER:
        paths += [
            *crate_closure("client/myna-piper"),
            "client/Cargo.toml",
            "client/Cargo.lock",
            "client/rust-toolchain.toml",
            "dev/stage-onnxruntime.sh",
            *FETCHER,
            "server/uv.lock",
        ]
    elif snap == DIARIZATION:
        paths += [
            *crate_closure("client/myna-diarization"),
            "client/Cargo.toml",
            "client/Cargo.lock",
            "client/rust-toolchain.toml",
            "dev/stage-onnxruntime.sh",
            *FETCHER,
            "server/uv.lock",
        ]
    else:
        paths += ["server/src", "server/pyproject.toml", "server/uv.lock", *MODEL_SCRIPTS[snap]]
        if snap == "whisper":
            paths.append("server/native/amd_npu_whisper")
    return paths


def main() -> int:
    if len(sys.argv) != 2 or sys.argv[1] not in (MYNA, *TEXT, DIARIZATION, PIPER, *MODEL_SCRIPTS):
        print(__doc__, file=sys.stderr)
        return 2
    paths = inputs(sys.argv[1])
    listing = subprocess.run(  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
        ["git", "-C", str(ROOT), "ls-files", "-s", "--", *paths, *excluded(sys.argv[1])],  # noqa: S607 - trusted local argv; approval in lint-suppressions.toml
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
