# ruff: noqa: PT009 - stdlib unittest without pytest; approval in lint-suppressions.toml
"""A snap server with no model fitting its engine stops once instead of crash-looping."""

import json
import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SCRIPTS = [
    s for s in sorted(ROOT.glob("*-snap/scripts/server.sh")) if "modelctl run" in s.read_text()
]

FAKE = """#!/bin/bash
case "$1" in
    status) cat "$FAKE_STATUS" ;;
    run) echo "ran: $*" ;;
esac
"""


def run(script: Path, status: dict) -> subprocess.CompletedProcess:
    with tempfile.TemporaryDirectory() as tmp:
        bindir = Path(tmp, "bin")
        bindir.mkdir()
        fake = bindir / "modelctl"
        fake.write_text(FAKE)
        fake.chmod(0o755)
        Path(tmp, "status.json").write_text(json.dumps(status))
        env = {
            "PATH": f"{bindir}:{os.environ['PATH']}",
            "FAKE_STATUS": str(Path(tmp, "status.json")),
            "SNAP": "/snap/x",
        }
        return subprocess.run(  # noqa: S603 - approval in lint-suppressions.toml
            ["/bin/bash", str(script)], env=env, capture_output=True, text=True, check=False
        )


@unittest.skipUnless(shutil.which("jq"), "jq missing")
class ServerNoModelTests(unittest.TestCase):
    def test_every_adapter_snap_has_the_wrapper(self):
        self.assertGreaterEqual(len(SCRIPTS), 5)

    def test_an_engine_no_model_fits_is_not_started(self):
        status = {
            "engine": "nvidia-gpu",
            "model": None,
            "notices": ["No model for nvidia-gpu fits system requirements. Run 'x' for details"],
        }
        for script in SCRIPTS:
            done = run(script, status)
            self.assertEqual(done.returncode, 0, script)
            self.assertNotIn("ran:", done.stdout, script)
            self.assertIn("Not starting the nvidia-gpu engine", done.stderr, script)

    def test_a_working_engine_is_run(self):
        for status in ({"engine": "cpu"}, {"engine": "cpu", "notices": None}):
            for script in SCRIPTS:
                done = run(script, status)
                self.assertEqual(done.returncode, 0, script)
                self.assertIn("ran: run -- /snap/x/engines/cpu/server", done.stdout, script)


if __name__ == "__main__":
    unittest.main()
