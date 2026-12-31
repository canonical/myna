# ruff: noqa: PT009 - stdlib unittest without pytest; approval in lint-suppressions.toml
"""The nightly refuses a run that shared the box with anything of ours or anything busy."""

import importlib.util
import os
import subprocess
import sys
import time
import unittest
from pathlib import Path

DEV = Path(__file__).resolve().parent.parent
SPEC = importlib.util.spec_from_file_location(
    "foreign_load", DEV / "perf-nightly" / "foreign_load.py"
)
foreign_load = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(foreign_load)

SPIN = "import os\nos.nice(19)\nwhile True: pass"


def synthetic(ticks):
    """Own tree 100 -> 101; 200 busy stranger; 300 idle myna orphan; 400 pipewire; 600 snap."""
    return {
        100: (1, 0, ["make", "perf-gate"]),
        101: (100, ticks, ["python3", "dev/perf_gate.py"]),
        200: (1, ticks, ["/usr/bin/ffmpeg", "-i", "x"]),
        300: (1, 0, ["/x/target/release/myna-desktop", "--provider-dir", "/y"]),
        400: (1, ticks, ["/usr/bin/pipewire"]),
        500: (1, 0, ["/usr/bin/sleep", "9"]),
        600: (
            1,
            0,
            ["/snap/myna/x11/bin/myna-desktop", "--backend-dir", "/var/snap/myna/x11/backend"],
        ),
    }


class Foreign(unittest.TestCase):
    def test_busy_strangers_and_any_myna_outside_the_tree_are_named(self):
        busy = foreign_load.TICKS * 2
        found = foreign_load.foreign(synthetic(0), synthetic(busy), 100, 2.0)
        self.assertEqual([pid for _, pid, _ in found], [200, 300])

    def test_a_slow_stranger_is_not_named(self):
        quiet = int(foreign_load.TICKS * 2 * 0.05)
        found = foreign_load.foreign(synthetic(0), synthetic(quiet), 100, 2.0)
        self.assertEqual([pid for _, pid, _ in found], [300])

    def test_a_nice_19_spinner_outside_the_tree_is_seen_live(self):
        spinner = subprocess.Popen(  # noqa: S603 - approval in lint-suppressions.toml
            [sys.executable, "-c", SPIN], start_new_session=True
        )
        try:
            before = foreign_load.snapshot()
            time.sleep(1.0)
            found = foreign_load.foreign(before, foreign_load.snapshot(), -1, 1.0)
            self.assertIn(spinner.pid, [pid for _, pid, _ in found])
            found = foreign_load.foreign(before, foreign_load.snapshot(), os.getpid(), 1.0)
            self.assertNotIn(spinner.pid, [pid for _, pid, _ in found])
        finally:
            spinner.kill()
            spinner.wait()


if __name__ == "__main__":
    unittest.main()
