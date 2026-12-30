"""A killed perf run must not leave its daemon behind."""

import os
import signal
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path

DEV = Path(__file__).resolve().parent.parent

PARENT = """
import subprocess, sys
sys.path.insert(0, sys.argv[1])
import perf_session
child = subprocess.Popen(["sleep", "300"], preexec_fn=perf_session.die_with_parent)
print(child.pid, flush=True)
import time
time.sleep(300)
"""


class DieWithParent(unittest.TestCase):
    def test_a_killed_parent_takes_its_child_with_it(self):
        with tempfile.TemporaryDirectory():
            parent = subprocess.Popen(  # noqa: S603 - approval in lint-suppressions.toml
                [sys.executable, "-c", PARENT, str(DEV)],
                stdout=subprocess.PIPE,
                text=True,
            )
            child = int(parent.stdout.readline())
            os.kill(child, 0)
            parent.send_signal(signal.SIGKILL)
            parent.wait()
            deadline = time.time() + 5
            while time.time() < deadline:
                try:
                    state = Path(f"/proc/{child}/stat").read_text().split(") ")[1][0]
                except FileNotFoundError:
                    return
                if state == "Z":
                    return
                time.sleep(0.1)
            os.kill(child, signal.SIGKILL)
            self.fail("the child outlived its parent")


if __name__ == "__main__":
    unittest.main()
