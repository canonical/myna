"""The parakeet server starts with no model, through the real start path.

A fresh install has no model component. `server.sh` must not ask modelctl for
a status (which needs an active model) or run `modelctl run` (which waits for
the model's components); it must start the engine script, which starts
myna-server with the component path as MODEL_DIR. This test runs the real
`server.sh`, the real CPU engine script and the real myna-server against an
empty component directory, waits for the provider socket and asks
`models.list`. A fake modelctl/snapctl stand in for snapd's config, and a
wrapper execs this test venv's myna-server.
"""

from __future__ import annotations

import asyncio
import json
import os
import subprocess
import sys
import time
from pathlib import Path

import pytest
from websockets.asyncio.client import unix_connect

pytestmark = pytest.mark.repo_tree

REPO_ROOT = Path(__file__).resolve().parents[2]
SCRIPT = REPO_ROOT / "parakeet-snap" / "scripts" / "server.sh"

SNAPCTL = """#!/bin/bash
set -u
case "$1" in
  get)
    case "$2" in
      cache.active-engine) echo "${TEST_ACTIVE_ENGINE:-cpu}" ;;
      *) exit 1 ;;
    esac ;;
  *)
    echo "unexpected snapctl: $*" >&2
    exit 1 ;;
esac
"""

# The engine script reads these; anything else (status/run) is the old,
# model-dependent path and must not be called at start.
MODELCTL = """#!/bin/bash
set -u
case "$1" in
  get)
    case "$2" in
      ws.unix-socket) echo "$TEST_SOCKET" ;;
      sleep-idle-seconds) echo 300 ;;
      streaming) echo true ;;
      stream-arm-seconds) echo 15 ;;
      stream-silence-cut-seconds) echo 0.5 ;;
      stream-force-cut-seconds) echo 60 ;;
      stream-partial-cadence-seconds) echo 0.5 ;;
      stream-partial-tail-seconds) echo 0 ;;
      *) exit 1 ;;
    esac ;;
  *)
    printf '%s\\n' "$*" >>"$TEST_MODELCTL_LOG"
    echo "server start must not call modelctl $1" >&2
    exit 1 ;;
esac
"""


class Sandbox:
    """A throwaway snap root with the real engine tree and fake snap tools."""

    def __init__(
        self,
        tmp_path: Path,
        *,
        active_engine: str = "cpu",
        components: tuple[str, ...] = (),
        real_server: bool = True,
    ) -> None:
        self.root = tmp_path
        self.snap = tmp_path / "snap"
        (self.snap / "bin").mkdir(parents=True)
        self.components = tmp_path / "components"
        self.components.mkdir()
        for component in components:
            (self.components / component).mkdir()
        self.common = tmp_path / "common"
        self.common.mkdir()
        self.data = tmp_path / "data"
        self.data.mkdir()
        self.socket = self.common / "share" / "provider" / "myna.sock"
        if real_server:
            (self.snap / "engines").symlink_to(REPO_ROOT / "parakeet-snap/engines")
            (self.snap / "models").symlink_to(REPO_ROOT / "parakeet-snap/models")
            (self.snap / "runtimes").symlink_to(REPO_ROOT / "parakeet-snap/runtimes")
            wrapper = self.snap / "bin" / "myna-server"
            wrapper.write_text(
                f'#!/bin/sh\nexec "{sys.executable}" -m myna.server "$@"\n',
                encoding="utf-8",
            )
            wrapper.chmod(0o755)
        else:
            for engine in ("cpu", "nvidia-gpu"):
                server = self.snap / "engines" / engine / "server"
                server.parent.mkdir(parents=True)
                server.write_text(
                    f'#!/bin/bash\necho "engine {engine}"\n',
                    encoding="utf-8",
                )
                server.chmod(0o755)
        self.bin = tmp_path / "bin"
        self.bin.mkdir()
        for name, body in (("snapctl", SNAPCTL), ("modelctl", MODELCTL)):
            path = self.bin / name
            path.write_text(body, encoding="utf-8")
            path.chmod(0o755)
        self.modelctl_log = tmp_path / "modelctl.log"
        self.env = {
            "PATH": f"{self.bin}:{os.environ.get('PATH', '')}",
            "SNAP": str(self.snap),
            "SNAP_COMPONENTS": str(self.components),
            "SNAP_COMMON": str(self.common),
            "SNAP_DATA": str(self.data),
            "SNAP_NAME": "myna-parakeet",
            "SNAP_INSTANCE_NAME": "myna-parakeet",
            "SNAP_REVISION": "1",
            "SNAP_VERSION": "test",
            "TEST_SOCKET": str(self.socket),
            "TEST_MODELCTL_LOG": str(self.modelctl_log),
            "TEST_ACTIVE_ENGINE": active_engine,
        }

    def modelctl_calls(self) -> list[str]:
        if not self.modelctl_log.exists():
            return []
        return self.modelctl_log.read_text(encoding="utf-8").splitlines()


def _stop(proc: subprocess.Popen[str]) -> None:
    if proc.poll() is None:
        proc.terminate()
        try:
            proc.wait(timeout=10)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait()


def _wait_for_socket(socket: Path, proc: subprocess.Popen[str], timeout: float = 30.0) -> None:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if socket.exists():
            return
        if proc.poll() is not None:
            stdout, stderr = proc.communicate(timeout=5)
            pytest.fail(
                f"the server exited ({proc.returncode}) before binding\n"
                f"stdout:\n{stdout}\nstderr:\n{stderr}"
            )
        time.sleep(0.05)
    _stop(proc)
    pytest.fail("the server did not bind the provider socket")


async def _startup_rpc(socket: Path) -> tuple[dict, dict, dict]:
    async with unix_connect(str(socket), ping_interval=None) as ws:
        greeting = json.loads(await ws.recv())
        await ws.send(json.dumps({"type": "models.list", "rpc_version": "1"}))
        listing = json.loads(await ws.recv())
        # The absent-model remove is an unprivileged no-op: accepted absent,
        # with no prompt and no state write.
        await ws.send(
            json.dumps(
                {
                    "type": "models.remove",
                    "rpc_version": "1",
                    "id": "model-parakeet-int8",
                }
            )
        )
        removed = json.loads(await ws.recv())
        return greeting, listing, removed


def test_a_fresh_install_starts_and_serves_models_list(tmp_path: Path) -> None:
    box = Sandbox(tmp_path)
    proc = subprocess.Popen(  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
        ["bash", str(SCRIPT)],  # noqa: S607 - trusted local argv; approval in lint-suppressions.toml
        env=box.env,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    try:
        _wait_for_socket(box.socket, proc)

        greeting, listing, removed = asyncio.run(_startup_rpc(box.socket))

        assert greeting["type"] == "session.created"
        assert greeting["rpc_versions"] == ["1"]
        assert listing["type"] == "models"
        by_id = {model["id"]: model for model in listing["data"]["models"]}
        assert set(by_id) == {"model-parakeet-int8", "model-parakeet-fp32"}
        assert by_id["model-parakeet-int8"]["state"] == "absent"
        assert by_id["model-parakeet-int8"]["active"] is True
        assert removed["type"] == "model.accepted"
        assert removed["data"]["state"] == "absent"
        assert proc.poll() is None, "the server exited instead of serving without a model"
        assert (box.socket.parent / "provider.env").exists()
        assert box.modelctl_calls() == [], "the start must not call modelctl status or run"

        state_path = box.common / "model-state.json"
        assert not state_path.exists(), "the no-op remove writes no state"
        assert not (box.socket.parent / "model-state.json").exists()
    finally:
        _stop(proc)


@pytest.mark.parametrize(
    ("active_engine", "gpu_runtime", "expected"),
    [
        ("cpu", False, "engine cpu"),
        ("", False, "engine cpu"),
        ("bogus", False, "engine cpu"),
        ("nvidia-gpu", False, "engine cpu"),
        ("nvidia-gpu", True, "engine nvidia-gpu"),
    ],
)
def test_the_engine_is_selected_without_modelctl(
    tmp_path: Path,
    active_engine: str,
    gpu_runtime: bool,
    expected: str,
) -> None:
    components = ("gpu-nvidia",) if gpu_runtime else ()
    box = Sandbox(
        tmp_path,
        active_engine=active_engine,
        components=components,
        real_server=False,
    )

    result = subprocess.run(  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
        ["bash", str(SCRIPT)],  # noqa: S607 - trusted local argv; approval in lint-suppressions.toml
        env=box.env,
        capture_output=True,
        text=True,
        timeout=10,
    )

    assert result.returncode == 0, result.stderr
    assert result.stdout.strip() == expected
    assert box.modelctl_calls() == []


@pytest.mark.parametrize("engine", ["cpu", "nvidia-gpu"])
def test_the_engines_keep_model_state_outside_the_provider_share(engine: str) -> None:
    text = (REPO_ROOT / "parakeet-snap" / "engines" / engine / "server").read_text(encoding="utf-8")

    assert '--model-state "$SNAP_COMMON/model-state.json"' in text


def test_server_script_parses() -> None:
    subprocess.run(["bash", "-n", str(SCRIPT)], check=True)  # noqa: S603, S607 - trusted local argv; approval in lint-suppressions.toml


def test_the_script_has_no_install_or_modelctl_run_path() -> None:
    text = SCRIPT.read_text(encoding="utf-8")
    code = "\n".join(line for line in text.splitlines() if not line.lstrip().startswith("#"))

    assert "snapctl install" not in code
    assert "modelctl run" not in code
    assert "modelctl status" not in code
    assert "model-status" not in code
