"""The parakeet server starts with no model, and never installs one itself.

The weights are a snap component, installed only when the user asks for it
from Myna Settings (the server's model-management RPC). A fresh install must
start the engine anyway, serve the session contract and the RPC, and leave the
component alone. These tests run the real script with fake ``modelctl``,
``jq`` and ``snapctl``; no snapd, no store, no download.
"""

from __future__ import annotations

import os
import subprocess
from pathlib import Path

import pytest

pytestmark = pytest.mark.repo_tree

REPO_ROOT = Path(__file__).resolve().parents[2]
SCRIPT = REPO_ROOT / "parakeet-snap" / "scripts" / "server.sh"

MODELCTL = """#!/bin/bash
set -u
case "${1:-}" in
    status) echo '{"engine":"cpu"}' ;;
    run)
        shift
        printf '%s\\n' "$*" >>"$TEST_MODELCTL_LOG"
        ;;
    *) echo "modelctl: unexpected arguments: $*" >&2; exit 2 ;;
esac
"""

# The script's only jq use is `jq -r .engine` over modelctl's status JSON. The
# test image does not carry jq, so answer it here.
JQ = """#!/bin/bash
set -u
cat >/dev/null
echo cpu
"""

# Any snapctl call is a failure: a start must never install a component.
SNAPCTL = """#!/bin/bash
set -u
printf '%s\\n' "$*" >>"$TEST_SNAPCTL_LOG"
echo "server start must not call snapctl" >&2
exit 1
"""


class Sandbox:
    def __init__(self, tmp_path: Path) -> None:
        self.root = tmp_path
        self.bin = tmp_path / "bin"
        self.bin.mkdir()
        for name, body in (("modelctl", MODELCTL), ("jq", JQ), ("snapctl", SNAPCTL)):
            path = self.bin / name
            path.write_text(body, encoding="utf-8")
            path.chmod(0o755)
        self.snap_common = tmp_path / "common"
        self.share = self.snap_common / "share" / "provider"
        self.snap = tmp_path / "snap"
        (self.snap / "engines" / "cpu").mkdir(parents=True)
        self.modelctl_log = tmp_path / "modelctl.log"
        self.snapctl_log = tmp_path / "snapctl.log"
        self.env = {
            "PATH": f"{self.bin}:{os.environ.get('PATH', '')}",
            "SNAP": str(self.snap),
            "SNAP_COMMON": str(self.snap_common),
            "SNAP_COMPONENTS": str(tmp_path / "components"),
            "SNAP_NAME": "myna-parakeet",
            "SNAP_INSTANCE_NAME": "myna-parakeet",
            "TEST_MODELCTL_LOG": str(self.modelctl_log),
            "TEST_SNAPCTL_LOG": str(self.snapctl_log),
        }

    def run(self) -> subprocess.CompletedProcess[str]:
        return subprocess.run(
            ["bash", str(SCRIPT)],
            env=self.env,
            text=True,
            capture_output=True,
            timeout=30,
        )

    def modelctl_calls(self) -> list[str]:
        if not self.modelctl_log.exists():
            return []
        return self.modelctl_log.read_text(encoding="utf-8").splitlines()

    def snapctl_calls(self) -> list[str]:
        if not self.snapctl_log.exists():
            return []
        return self.snapctl_log.read_text(encoding="utf-8").splitlines()


def test_server_script_parses() -> None:
    subprocess.run(["bash", "-n", str(SCRIPT)], check=True)


def test_a_fresh_start_serves_without_installing_a_model(tmp_path: Path) -> None:
    box = Sandbox(tmp_path)

    result = box.run()

    assert result.returncode == 0, result.stderr
    assert box.snapctl_calls() == [], "a start must never install a component"
    assert box.modelctl_calls() == [f"-- {box.snap}/engines/cpu/server"]
    assert not (box.share / "model-status").exists(), "no first-run download state"
    assert not (box.share / "provider.env").exists(), "myna-server writes provider.env"


def test_the_script_has_no_install_path_left() -> None:
    text = SCRIPT.read_text(encoding="utf-8")
    code = "\n".join(line for line in text.splitlines() if not line.lstrip().startswith("#"))

    assert "snapctl" not in code
    assert "model-status" not in code
    assert "install_model" not in code
