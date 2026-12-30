"""``under_perf_lock`` (e2e-tests/vm/lib.sh): a VM refresh never overlaps a measurement."""

from __future__ import annotations

import os
import subprocess
import time
from pathlib import Path

import pytest

pytestmark = pytest.mark.repo_tree

LIB = Path(__file__).resolve().parents[2] / "e2e-tests/vm/lib.sh"


def under_lock(lock: Path | None, *argv: str, **popen) -> subprocess.Popen[str]:
    env = {**os.environ, "E2E_PERF_WANT_POLL": "0.1"}
    if lock is None:
        env.pop("E2E_PERF_LOCK", None)
    else:
        env["E2E_PERF_LOCK"] = str(lock)
    return subprocess.Popen(  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
        ["bash", "-c", f'source "{LIB}"; under_perf_lock "$@"', "_", *argv],  # noqa: S607 - trusted local argv; approval in lint-suppressions.toml
        env=env,
        text=True,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        **popen,
    )


def test_without_a_lock_the_command_just_runs() -> None:
    proc = under_lock(None, "echo", "ran")
    assert proc.communicate(timeout=30)[0].strip() == "ran"
    assert proc.returncode == 0


def test_the_command_holds_the_shared_lock_and_its_status_comes_back(tmp_path: Path) -> None:
    lock = tmp_path / "perf-gate.lock"
    probe = f'flock -n -x "{lock}" true && echo exclusive-free || echo exclusive-blocked; exit 7'
    proc = under_lock(lock, "bash", "-c", probe)
    assert proc.communicate(timeout=30)[0].strip() == "exclusive-blocked"
    assert proc.returncode == 7


def test_an_exclusive_measurement_waiting_holds_the_refresh_back(tmp_path: Path) -> None:
    lock = tmp_path / "perf-gate.lock"
    want = tmp_path / "perf-gate.want-x"
    want.write_text("lane: a measurement\n")
    proc = under_lock(lock, "echo", "ran")
    time.sleep(1.0)
    assert proc.poll() is None, "started while want-x existed"
    want.unlink()
    assert proc.communicate(timeout=30)[0].strip() == "ran"


def test_a_running_exclusive_holder_is_waited_for(tmp_path: Path) -> None:
    lock = tmp_path / "perf-gate.lock"
    holder = subprocess.Popen(  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
        ["flock", "-x", str(lock), "sleep", "2"],  # noqa: S607 - trusted local argv; approval in lint-suppressions.toml
    )
    time.sleep(0.5)
    start = time.monotonic()
    proc = under_lock(lock, "echo", "ran")
    assert proc.communicate(timeout=30)[0].strip() == "ran"
    holder.wait()
    assert time.monotonic() - start > 1.0
