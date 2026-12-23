#!/usr/bin/python3 -I
"""Tests for shell_crashes_unexplained in dictation-lib.sh (python3 -I this file)."""

import subprocess
import sys
import unittest
from pathlib import Path

sys.dont_write_bytecode = True
LIB = Path(__file__).with_name("dictation-lib.sh")

OFFENDER = (
    "Attempting to call back into JSAPI during the sweeping phase of GC.\n"
    "The offending signal was destroy on Gjs_extension_layoutsManager_PanelIndicator 0x1.\n"
)
CRASH = "GNOME Shell crashed with signal 6\n"
EXT = "/usr/local/share/gnome-shell/extensions/myna-shell@canonical.com"
MINE = f"#2 file://{EXT}/host.js:1\n"
LOADED = f"Extension myna-shell@canonical.com already installed in {EXT}.\n"


def unexplained(journal: str) -> list[str]:
    run = subprocess.run(
        ["bash", "-c", f'. "{LIB}"; shell_crashes_unexplained'],
        input=journal,
        capture_output=True,
        text=True,
        env={"PATH": "/usr/bin:/bin"},
        check=False,
    )
    return run.stdout.splitlines()


STARTED = "Registering session with GDM\n"
BUSGONE = (
    "dbus[1369]: arguments to dbus_connection_send_with_reply() were incorrect, "
    'assertion "connection != NULL" failed in file ../../dbus/dbus-connection.c line 3434.\n'
)


class ShellCrashes(unittest.TestCase):
    def test_no_crash_prints_nothing(self):
        self.assertEqual(unexplained("all well\n"), [])

    def test_the_teardown_abort_is_explained(self):
        self.assertEqual(unexplained(LOADED + OFFENDER + CRASH), [])

    def test_a_crash_without_the_signature_stays(self):
        self.assertEqual(len(unexplained("x\n" + CRASH)), 1)

    def test_a_frame_of_our_extension_keeps_the_crash(self):
        self.assertEqual(len(unexplained(OFFENDER + MINE + CRASH)), 1)
        self.assertEqual(len(unexplained(OFFENDER + CRASH + MINE)), 1)

    def test_the_signature_after_the_crash_does_not_explain_it(self):
        self.assertEqual(len(unexplained(CRASH + OFFENDER)), 1)

    def test_a_crash_far_from_the_signature_stays(self):
        self.assertEqual(len(unexplained(OFFENDER + "filler\n" * 700 + CRASH)), 1)

    def test_a_just_started_shell_that_lost_the_bus_is_explained(self):
        self.assertEqual(unexplained(STARTED + "x\n" + BUSGONE + CRASH), [])

    def test_the_lost_bus_without_a_start_stays(self):
        self.assertEqual(len(unexplained(BUSGONE + CRASH)), 1)

    def test_a_start_without_the_lost_bus_stays(self):
        self.assertEqual(len(unexplained(STARTED + CRASH)), 1)

    def test_the_lost_bus_far_before_the_crash_stays(self):
        self.assertEqual(len(unexplained(STARTED + BUSGONE + "x\n" * 20 + CRASH)), 1)

    def test_a_frame_of_our_extension_keeps_a_lost_bus_crash(self):
        self.assertEqual(len(unexplained(STARTED + BUSGONE + MINE + CRASH)), 1)


if __name__ == "__main__":
    unittest.main()
