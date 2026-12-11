"""The parakeet server's first-run model install, without snapd or a download.

``parakeet-snap/scripts/server.sh`` is the trigger that fetches the int8 model
component on a fresh install. The install hook must not do it (a component
install from a hook joins the seed change), so the daemon does, and the script
has to survive an offline first boot without crash-looping.

These tests run the real script with a fake ``snapctl`` (and a fake
``modelctl``/``jq`` for the engine lookup), asserting the state machine the
desktop reads from ``model-status``: downloading, ready, and error-with-retry.
No store, no network, no 700 MB download.
"""

from __future__ import annotations

import os
import subprocess
import time
from pathlib import Path

import pytest

pytestmark = pytest.mark.repo_tree

REPO_ROOT = Path(__file__).resolve().parents[2]
SCRIPT = REPO_ROOT / "parakeet-snap" / "scripts" / "server.sh"
COMPONENT = "model-parakeet-int8"

# A fake snapctl: records each call, optionally fails the first N, copies the
# status file as it is at install time, and creates the component on success.
SNAPCTL = """#!/bin/bash
set -u
printf '%s\\n' "$*" >>"$TEST_SNAPCTL_LOG"
if [ -n "${TEST_STATUS_AT_INSTALL:-}" ]; then
    cp "$SNAP_COMMON/share/provider/model-status" "$TEST_STATUS_AT_INSTALL" 2>/dev/null || true
fi
if [ -n "${TEST_SNAPCTL_SLEEP:-}" ]; then
    sleep "$TEST_SNAPCTL_SLEEP"
fi
calls=$(wc -l <"$TEST_SNAPCTL_LOG")
if [ "$calls" -le "${TEST_SNAPCTL_FAILS:-0}" ]; then
    echo "error: cannot install component: network is unreachable" >&2
    exit 1
fi
mkdir -p "$SNAP_COMPONENTS/$TEST_COMPONENT"
"""

# A fake modelctl: answers the engine lookup and records the server it is
# asked to run, so the test can assert the server starts only when ready.
MODELCTL = """#!/bin/bash
set -u
case "${1:-}" in
    get) echo "/var/snap/myna-parakeet/common/share/provider/myna.sock" ;;
    status) echo '{"engine":"cpu"}' ;;
    run)
        shift
        printf '%s\\n' "$*" >>"$TEST_MODELCTL_LOG"
        ;;
    *) echo "modelctl: unexpected arguments: $*" >&2; exit 2 ;;
esac
"""

# The script's only jq use is `jq -r .engine` over modelctl's status JSON. The
# test image does not carry jq, so answer it here; the real expression is one
# field of a JSON object this fake modelctl also produces.
JQ = """#!/bin/bash
set -u
cat >/dev/null
echo cpu
"""


class Sandbox:
    """A throwaway snap root with the script's environment and fake tools."""

    def __init__(self, tmp_path: Path, fails: int = 0, component: bool = False) -> None:
        self.root = tmp_path
        self.bin = tmp_path / "bin"
        self.bin.mkdir()
        for name, body in (("snapctl", SNAPCTL), ("modelctl", MODELCTL), ("jq", JQ)):
            path = self.bin / name
            path.write_text(body, encoding="utf-8")
            path.chmod(0o755)
        self.snap_common = tmp_path / "common"
        self.share = self.snap_common / "share" / "provider"
        self.components = tmp_path / "components"
        self.components.mkdir()
        self.snap = tmp_path / "snap"
        (self.snap / "engines" / "cpu").mkdir(parents=True)
        self.snapctl_log = tmp_path / "snapctl.log"
        self.modelctl_log = tmp_path / "modelctl.log"
        self.status_at_install = tmp_path / "status-at-install"
        if component:
            (self.components / COMPONENT).mkdir()
        self.env = {
            "PATH": f"{self.bin}:{os.environ.get('PATH', '')}",
            "SNAP": str(self.snap),
            "SNAP_COMMON": str(self.snap_common),
            "SNAP_COMPONENTS": str(self.components),
            "SNAP_NAME": "myna-parakeet",
            "SNAP_INSTANCE_NAME": "myna-parakeet",
            "TEST_COMPONENT": COMPONENT,
            "TEST_SNAPCTL_LOG": str(self.snapctl_log),
            "TEST_MODELCTL_LOG": str(self.modelctl_log),
            "TEST_STATUS_AT_INSTALL": str(self.status_at_install),
            "TEST_SNAPCTL_FAILS": str(fails),
            "MYNA_MODEL_INSTALL_RETRY_SECONDS": "1",
        }

    def run(self, timeout: float = 30) -> subprocess.CompletedProcess[str]:
        return subprocess.run(
            ["bash", str(SCRIPT)],
            env=self.env,
            text=True,
            capture_output=True,
            timeout=timeout,
        )

    def status(self) -> dict[str, str]:
        text = (self.share / "model-status").read_text(encoding="utf-8")
        return dict(line.split("=", 1) for line in text.splitlines() if line)

    def snapctl_calls(self) -> list[str]:
        if not self.snapctl_log.exists():
            return []
        return self.snapctl_log.read_text(encoding="utf-8").splitlines()

    def modelctl_calls(self) -> list[str]:
        if not self.modelctl_log.exists():
            return []
        return self.modelctl_log.read_text(encoding="utf-8").splitlines()


def test_server_script_parses() -> None:
    subprocess.run(["bash", "-n", str(SCRIPT)], check=True)


def test_a_fresh_install_downloads_then_starts_the_server(tmp_path: Path) -> None:
    box = Sandbox(tmp_path)
    result = box.run()
    assert result.returncode == 0, result.stderr

    # The desktop saw "downloading" while snapd was fetching, with the size.
    during = dict(
        line.split("=", 1)
        for line in box.status_at_install.read_text(encoding="utf-8").splitlines()
        if line
    )
    assert during["STATE"] == "downloading"
    assert during["COMPONENT"] == COMPONENT
    assert during["SIZE"] == "~700 MB"

    # Then the model is ready and the server starts against it.
    status = box.status()
    assert status["STATE"] == "ready"
    assert status["COMPONENT"] == COMPONENT
    assert "MESSAGE" not in status
    assert box.snapctl_calls() == [f"install +{COMPONENT}"]
    assert box.modelctl_calls() == [f"-- {box.snap}/engines/cpu/server"]
    assert not list(box.share.glob("*.tmp")), "an atomic write left its temporary behind"


def test_provider_env_is_written_beside_the_status(tmp_path: Path) -> None:
    """Consumers identify the downloading provider before myna-server runs."""
    box = Sandbox(tmp_path)
    assert box.run().returncode == 0
    assert (box.share / "provider.env").read_text(encoding="utf-8") == (
        "SNAP_NAME=myna-parakeet\n"
        "SNAP_INSTANCE_NAME=myna-parakeet\n"
        "UNIX_SOCKET=myna.sock\n"
    )


def test_an_installed_component_skips_the_install(tmp_path: Path) -> None:
    box = Sandbox(tmp_path, component=True)
    assert box.run().returncode == 0
    assert box.status()["STATE"] == "ready"
    assert box.snapctl_calls() == []
    assert box.modelctl_calls() == [f"-- {box.snap}/engines/cpu/server"]


def test_a_failed_install_reports_error_and_retries(tmp_path: Path) -> None:
    """Offline first boot: the daemon stays up in STATE=error and tries again."""
    box = Sandbox(tmp_path, fails=10_000)
    proc = subprocess.Popen(
        ["bash", str(SCRIPT)],
        env=box.env,
        text=True,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
    )
    try:
        deadline = time.monotonic() + 10
        while time.monotonic() < deadline:
            if (box.share / "model-status").exists() and box.status()["STATE"] == "error":
                break
            assert proc.poll() is None, "the daemon exited instead of staying up"
            time.sleep(0.05)
        else:
            pytest.fail("the script never reported STATE=error")

        # Still alive after the failure, and already trying again: the retry
        # delay is 1 s in this sandbox, so the second attempt is under way.
        assert proc.poll() is None
        deadline = time.monotonic() + 5
        while len(box.snapctl_calls()) < 2 and time.monotonic() < deadline:
            time.sleep(0.05)
        assert len(box.snapctl_calls()) >= 2, "the install was not retried"

        status = box.status()
        assert status["STATE"] == "error"
        assert status["MESSAGE"]
        assert box.modelctl_calls() == [], "the server started without its model"
    finally:
        proc.terminate()
        proc.wait(timeout=10)


def test_a_retry_that_succeeds_starts_the_server(tmp_path: Path) -> None:
    box = Sandbox(tmp_path, fails=1)
    assert box.run().returncode == 0
    assert box.status()["STATE"] == "ready"
    assert len(box.snapctl_calls()) == 2
    assert box.modelctl_calls() == [f"-- {box.snap}/engines/cpu/server"]
