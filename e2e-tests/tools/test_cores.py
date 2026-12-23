#!/usr/bin/python3 -I
"""Tests for cores.sh harvest: python3 -I e2e-tests/tools/test_cores.py"""

import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

sys.dont_write_bytecode = True
TOOL = Path(__file__).with_name("cores.sh")


def harvest(coredumpctl_body):
    """Run harvest with a stand-in coredumpctl; the destination's files."""
    with tempfile.TemporaryDirectory() as tmp:
        bin_dir = Path(tmp, "bin")
        bin_dir.mkdir()
        stub = bin_dir / "coredumpctl"
        stub.write_text("#!/bin/sh\n" + coredumpctl_body)
        stub.chmod(0o755)
        dest = Path(tmp, "out", "cores")
        env = {"PATH": f"{bin_dir}:/usr/bin:/bin"}
        done = subprocess.run(
            ["/bin/bash", str(TOOL), "harvest", str(dest)],
            env=env,
            capture_output=True,
            text=True,
            check=False,
        )
        files = {p.name: p.read_text() for p in dest.glob("*.txt")} if dest.exists() else {}
        return done, files


class Harvest(unittest.TestCase):
    def test_a_run_with_no_crash_leaves_nothing(self):
        done, files = harvest('[ "$1" = list ] && exit 1\nexit 0\n')
        self.assertEqual((done.returncode, files, done.stdout), (0, {}, ""))

    def test_an_empty_list_leaves_nothing(self):
        done, files = harvest('[ "$1" = list ] && exit 0\nexit 0\n')
        self.assertEqual((done.returncode, files), (0, {}))

    def test_a_crash_keeps_the_list_and_the_backtrace(self):
        body = (
            'case "$1" in\n'
            '  list) echo "12:32 4835 1000 1000 SIGSEGV present gnome-shell" ;;\n'
            '  info) echo "Stack trace of thread 4835:"; echo "#0 meta_foo (libmutter.so)" ;;\n'
            "esac\n"
        )
        done, files = harvest(body)
        self.assertEqual(done.returncode, 0)
        self.assertIn("SIGSEGV", files["coredumpctl-list.txt"])
        self.assertIn("#0 meta_foo", files["coredumpctl-info.txt"])
        self.assertIn("gnome-shell crashed", done.stdout)

    def test_no_coredumpctl_is_no_crash(self):
        with tempfile.TemporaryDirectory() as tmp:
            done = subprocess.run(
                ["/bin/bash", str(TOOL), "harvest", f"{tmp}/x"],
                env={"PATH": "/nonexistent"},
                capture_output=True,
                text=True,
                check=False,
            )
        self.assertEqual(done.returncode, 0)

    def test_it_needs_a_command(self):
        done = subprocess.run(
            ["/bin/bash", str(TOOL)],
            env=dict(os.environ),
            capture_output=True,
            check=False,
        )
        self.assertEqual(done.returncode, 2)


if __name__ == "__main__":
    unittest.main()
