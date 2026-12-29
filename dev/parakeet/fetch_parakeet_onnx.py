"""Stage the Parakeet TDT 0.6B v3 int8 ONNX weights for non-snap adapter runs.

    python3 dev/parakeet/fetch_parakeet_onnx.py [--out-dir DIR]

The release, its sha256 and the files it ships are pinned in the model registry
(server/src/myna/models/data/speech.json), the same artifact the snap
stages; this installs it through myna-models into DIR (default
XDG_CACHE_HOME/myna/models/parakeet-tdt-0.6b-v3-int8), then moves the
encoder's weights beside its graph (externalize_encoder.py), the layout every
packaging ships. Why murmure's bundle
and not the istupakov HF export: see model-evaluation.md (its int8 encoder
collapses mid-audio on some inputs).
"""

from __future__ import annotations

import argparse
import dataclasses
import os
import subprocess
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "server" / "src"))

from myna.models import fetch, registry

ARTIFACT = "model-parakeet-int8"
EXTERNALIZE = Path(__file__).with_name("externalize_encoder.py")
ENCODER_DATA = "encoder-model.int8.onnx.data"


def default_model_dir() -> Path:
    cache = Path(os.environ.get("XDG_CACHE_HOME") or Path.home() / ".cache")
    return cache / "myna" / "models" / "parakeet-tdt-0.6b-v3-int8"


def converted(artifact: registry.Artifact, directory: Path) -> bool:
    """Whether directory is the pinned bundle with its encoder externalized."""
    if not (directory / ENCODER_DATA).is_file():
        return False
    others = [f for f in artifact.files if f.name != "encoder-model.int8.onnx"]
    return fetch.installed(dataclasses.replace(artifact, files=tuple(others)), directory)


def stage(out_dir: Path) -> Path:
    """Install the pinned bundle as out_dir with its encoder externalized, a
    no-op when it already is."""
    artifact = registry.load()[ARTIFACT]
    if converted(artifact, out_dir):
        return out_dir
    staged = fetch.install(
        artifact,
        out_dir.parent,
        fetch.default_cache(),
        name=out_dir.name,
        progress=fetch.eprint,
    )
    subprocess.run(["uv", "run", "--script", str(EXTERNALIZE), str(staged)], check=True)
    return staged


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--out-dir", type=Path, default=None)
    args = parser.parse_args()
    out_dir = stage(args.out_dir or default_model_dir())
    print(f"parakeet int8 ONNX ready: {out_dir}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
