"""``tests/testflinger/chain-soak.sh``: a chain of segments is judged by its worst process."""

from __future__ import annotations

import json
import os
import shutil
import subprocess
from pathlib import Path

import pytest

pytestmark = pytest.mark.repo_tree

REPO = Path(__file__).resolve().parents[2]

# A stand-in for submit.sh: each call leaves one segment's artifacts, flat or growing by SOAK_LEAK.
FAKE_SUBMIT = r"""#!/bin/bash
out=$(dirname "$0")/out/soak/artifacts
mkdir -p "$out"
python3 - "$out" "${SOAK_LEAK:-0}" <<'PY'
import json, sys
out, leak = sys.argv[1], int(sys.argv[2])
rows = [
    {"t": m * 60.0, "pid": 7, "comm": "server", "rss_kb": 500000 + m * leak, "fds": 20,
     "threads": 8, "sockets": 4}
    for m in range(240)
]
open(out + "/samples.jsonl", "w").write("".join(json.dumps(r) + "\n" for r in rows))
open(out + "/sessions.jsonl", "w").write(json.dumps({"clip": "a.wav", "chars": 9}) + "\n")
open(out + "/segment.json", "w").write(json.dumps(
    {"engine": "parakeet", "hours": 4, "warmup": 1800, "window": 1800, "commit": "c" * 40}))
PY
"""


def run_chain(tmp: Path, leak: int) -> subprocess.CompletedProcess[str]:
    tree = tmp / "tree"
    here = tree / "tests/testflinger"
    here.mkdir(parents=True)
    shutil.copy(REPO / "tests/testflinger/chain-soak.sh", here)
    shutil.copytree(REPO / "dev", tree / "dev", ignore=shutil.ignore_patterns("__pycache__"))
    fake = here / "fake-submit.sh"
    fake.write_text(FAKE_SUBMIT)
    fake.chmod(0o755)
    return subprocess.run(  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
        ["bash", str(here / "chain-soak.sh"), "queue"],  # noqa: S607 - trusted local argv; approval in lint-suppressions.toml
        env={
            **os.environ,
            "SUBMIT": str(fake),
            "SOAK_HOURS": "4",
            "SOAK_SEGMENT_HOURS": "4",
            "SOAK_LEAK": str(leak),
        },
        capture_output=True,
        text=True,
        timeout=120,
        check=False,
    )


def test_a_chain_of_flat_segments_is_green(tmp_path: Path) -> None:
    done = run_chain(tmp_path, 0)
    assert done.returncode == 0, done.stdout + done.stderr
    assert (tmp_path / "tree/tests/testflinger/out/soak/artifacts/joined/samples.jsonl").exists()


def test_a_leaking_segment_fails_the_chain(tmp_path: Path) -> None:
    done = run_chain(tmp_path, 1000)
    assert done.returncode == 1, done.stdout + done.stderr
    log = (tmp_path / "tree/tests/testflinger/out/soak/artifacts/soak.log").read_text()
    assert "<-- over" in log
    assert json.loads(
        (tmp_path / "tree/tests/testflinger/out/soak/artifacts/joined/segments.json").read_text()
    )
