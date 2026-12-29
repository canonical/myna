# ruff: noqa: PT009 - stdlib unittest without pytest; approval in lint-suppressions.toml
"""chug-split.sh puts a command on one half of the machine, and its children with it."""

import os
import subprocess
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parent / "chug-split.sh"
ALLOWED = ["sh", "-c", "sh -c 'grep Cpus_allowed_list /proc/self/status'"]


def allowed(mode: str, cpus: str) -> str:
    env = {**os.environ, "CHUG_MEASURED_CPUS": cpus, "CHUG_BACKGROUND_CPUS": cpus}
    out = subprocess.run(  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
        [str(SCRIPT), mode, *ALLOWED], env=env, capture_output=True, text=True, check=True
    )
    return out.stdout.split()[-1]


@unittest.skipIf(len(os.sched_getaffinity(0)) < 2, "needs two CPUs")
class SplitTests(unittest.TestCase):
    def test_each_half_pins_the_command_and_its_children(self):
        first, second = sorted(os.sched_getaffinity(0))[:2]
        self.assertEqual(allowed("measured", str(first)), str(first))
        self.assertEqual(allowed("background", str(second)), str(second))

    def test_no_command_is_a_usage_error(self):
        for args in ([], ["measured"], ["nonsense"]):
            done = subprocess.run(  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
                [str(SCRIPT), *args], capture_output=True, text=True, check=False
            )
            self.assertEqual(done.returncode, 2, args)


if __name__ == "__main__":
    unittest.main()
