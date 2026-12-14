#!/usr/bin/python3 -I
"""Tests for shot-driver.py's pointer: python3 -I e2e-tests/tools/test_shot_driver.py

The driver talks AT-SPI at import time; a stand-in `gi` lets the pointer helper
run against a fake xdotool that logs its calls."""

import importlib.util
import os
import stat
import subprocess
import sys
import tempfile
import types
import unittest
from pathlib import Path

sys.dont_write_bytecode = True
gi = types.ModuleType("gi")
gi.require_version = lambda *_: None
gi.repository = types.SimpleNamespace(Atspi=types.SimpleNamespace(), GLib=types.SimpleNamespace())
sys.modules["gi"] = gi
sys.modules["gi.repository"] = gi.repository
os.environ.setdefault("APP_PID", "1")
SPEC = importlib.util.spec_from_file_location(
    "shot_driver", Path(__file__).with_name("shot-driver.py")
)
driver = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(driver)

XDOTOOL = """#!/bin/sh
echo "$*" >> "$XDOTOOL_LOG"
case "$1" in
    getmouselocation) printf 'X=%s\\nY=%s\\nSCREEN=0\\nWINDOW=1\\n' "$POINTER_X" "$POINTER_Y" ;;
esac
[ "${XDOTOOL_FAIL:-}" != "$1" ] || exit 1
"""


class Pointer(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.log = Path(tmp.name, "calls")
        self.log.write_text("")
        tool = Path(tmp.name, "xdotool")
        tool.write_text(XDOTOOL)
        tool.chmod(tool.stat().st_mode | stat.S_IXUSR)
        env = {"PATH": f"{tmp.name}:{os.environ['PATH']}", "XDOTOOL_LOG": str(self.log)}
        saved = {k: os.environ.get(k) for k in (*env, "POINTER_X", "POINTER_Y", "XDOTOOL_FAIL")}
        os.environ.update(env)
        self.addCleanup(self.restore, saved)

    @staticmethod
    def restore(saved):
        for key, value in saved.items():
            if value is None:
                os.environ.pop(key, None)
            else:
                os.environ[key] = value

    def at(self, x, y):
        os.environ["POINTER_X"], os.environ["POINTER_Y"] = str(x), str(y)

    def calls(self):
        return self.log.read_text().splitlines()

    def test_a_pointer_elsewhere_moves_and_acts_in_one_call(self):
        self.at(10, 20)
        driver.pointer_do(100, 200, "click", "1")
        self.assertEqual(
            self.calls(), ["getmouselocation --shell", "mousemove --sync 100 200 click 1"]
        )

    def test_a_pointer_already_there_steps_aside_first(self):
        self.at(100, 200)
        driver.pointer_do(100, 200, "click", "1")
        self.assertEqual(
            self.calls(),
            [
                "getmouselocation --shell",
                "mousemove --sync 101 200",
                "mousemove --sync 100 200 click 1",
            ],
        )

    def test_one_matching_coordinate_is_not_there(self):
        for x, y in ((100, 7), (7, 200)):
            self.log.write_text("")
            self.at(x, y)
            driver.pointer_do(100, 200, "click", "1")
            self.assertEqual(len(self.calls()), 2, (x, y))

    def test_the_command_goes_through_whole(self):
        self.at(0, 0)
        driver.pointer_do(5, 6, "click", "--repeat", "3", "--delay", "30", "5")
        self.assertEqual(self.calls()[-1], "mousemove --sync 5 6 click --repeat 3 --delay 30 5")

    def test_a_failing_xdotool_is_not_ignored(self):
        self.at(0, 0)
        for failing in ("getmouselocation", "mousemove"):
            os.environ["XDOTOOL_FAIL"] = failing
            with self.assertRaises(subprocess.CalledProcessError, msg=failing):
                driver.pointer_do(1, 2, "click", "1")

    def test_a_failing_step_aside_is_not_ignored(self):
        self.at(1, 2)
        os.environ["XDOTOOL_FAIL"] = "mousemove"
        with self.assertRaises(subprocess.CalledProcessError):
            driver.pointer_do(1, 2, "click", "1")
        self.assertEqual(len(self.calls()), 2, "it stops at the step aside")


if __name__ == "__main__":
    unittest.main()
