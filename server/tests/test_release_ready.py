"""dev/release-ready.sh asks the store for the architectures snaps.yml builds."""

from __future__ import annotations

import json
import os
import re
import subprocess
from pathlib import Path

import pytest

pytestmark = pytest.mark.repo_tree

ROOT = Path(__file__).resolve().parents[2]
VERSION = "1.2.3"


def _snaps() -> list[str]:
    text = (ROOT / ".github/workflows/snaps.yml").read_text()
    match = re.search(r"^ *snap: \[(.*)\]$", text, re.M)
    assert match
    return match.group(1).replace(" ", "").split(",")


def _arches(snap: str, workflow: Path | None = None) -> list[str]:
    cmd = [str(ROOT / "dev/snap-arches.sh"), snap]
    if workflow:
        cmd.append(str(workflow))
    result = subprocess.run(cmd, check=True, capture_output=True, text=True)  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
    return result.stdout.split()


def test_an_excluded_pair_is_not_an_architecture_of_the_snap(tmp_path: Path) -> None:
    workflow = tmp_path / "w.yml"
    workflow.write_text(
        "        arch: [amd64, arm64]\n"
        "        snap: [a, b]\n"
        "        exclude:\n"
        "          - snap: a\n"
        "            arch: arm64\n"
        "          - arch: ${{ x && 'arm64' || 'none' }}\n"
        "        include:\n"
        "          - snap: b\n"
        "            arch: arm64\n"
    )
    assert _arches("a", workflow) == ["amd64"]
    assert _arches("b", workflow) == ["amd64", "arm64"]


def test_the_real_matrix_excludes_translation_on_arm64_only() -> None:
    assert _arches("translation") == ["amd64"]
    assert all(_arches(snap) == ["amd64", "arm64"] for snap in _snaps() if snap != "translation")


def _stub_curl(directory: Path) -> None:
    """Serve every snap at VERSION on the architectures the matrix builds."""
    info = {
        snap: {
            "channel-map": [
                {
                    "channel": {"track": "latest", "name": "edge", "architecture": arch},
                    "version": VERSION,
                }
                for arch in _arches(snap)
            ]
        }
        for snap in _snaps()
    }
    names = {"myna" if snap == "myna" else f"myna-{snap}": snap for snap in _snaps()}
    ppa = {
        "entries": [
            {"binary_package_version": f"{VERSION}-1", "distro_arch_series_link": "x/y/z/a/b"}
        ]
    }
    (directory / "data.json").write_text(
        json.dumps({"names": {n: info[s] for n, s in names.items()}, "ppa": ppa})
    )
    stub = directory / "curl"
    stub.write_text(
        "#!/bin/sh\nfor a; do url=$a; done\n"
        "case $url in\n"
        f'  *snaps/info/*) n=${{url##*/info/}}; n=${{n%%\\?*}}; jq -c ".names[\\"$n\\"]" {directory}/data.json ;;\n'
        f"  *) jq -c .ppa {directory}/data.json ;;\n"
        "esac\n"
    )
    stub.chmod(0o755)


def test_a_release_is_ready_without_the_arm64_build_the_matrix_excludes(tmp_path: Path) -> None:
    _stub_curl(tmp_path)
    env = {**os.environ, "PATH": f"{tmp_path}:{os.environ['PATH']}"}
    done = subprocess.run(  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
        [str(ROOT / "dev/release-ready.sh"), VERSION], env=env, capture_output=True, text=True
    )
    assert done.returncode == 0, done.stdout + done.stderr
    assert done.stdout.startswith("ready:")
