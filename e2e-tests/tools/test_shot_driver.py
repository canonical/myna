#!/usr/bin/python3 -I
"""Tests for shot-driver.py's pointer: python3 -I e2e-tests/tools/test_shot_driver.py

The driver talks AT-SPI at import time; a stand-in `gi` lets the pointer helper
run against a fake xdotool that logs its calls."""

import importlib.util
import itertools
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


class Node:
    """An accessible stand-in; `alive` False answers like a widget the app
    replaced."""

    def __init__(self, role="push button", name="", description="", alive=True):
        self.role, self.name, self.description, self.alive = role, name, description, alive
        self.presses = 0

    def _ask(self, value):
        if not self.alive:
            raise RuntimeError("object gone")
        return value

    def get_role_name(self):
        return self._ask(self.role)

    def get_name(self):
        return self._ask(self.name)

    def get_description(self):
        return self._ask(self.description)

    def get_n_actions(self):
        return self._ask(1)

    def get_action_name(self, _):
        return self._ask("click")

    def do_action(self, _):
        self.presses += 1
        return self._ask(True)


class Patched(unittest.TestCase):
    def patch(self, name, value):
        saved = getattr(driver, name)
        setattr(driver, name, value)
        self.addCleanup(setattr, driver, name, saved)


class Unnamed(Patched):
    def check(self, *nodes):
        self.patch("app", lambda: None)
        self.patch("walk", lambda _: [(n, 3) for n in nodes])
        return driver.unnamed()

    def test_a_live_widget_without_a_name_is_reported(self):
        self.assertEqual(self.check(Node("text")), ["[text] at depth 3"])

    def test_a_widget_replaced_since_the_walk_is_not_unnamed(self):
        self.assertEqual(self.check(Node("text", alive=False), Node("text", name="Report")), [])

    def test_a_widget_replaced_between_its_role_and_its_name(self):
        class Dies(Node):
            def get_role_name(self):
                self.alive = False
                return "text"

        self.assertEqual(self.check(Dies("text")), [])

    def test_a_description_names_it(self):
        self.assertEqual(self.check(Node("text", description="Search")), [])

    def test_a_label_is_no_control(self):
        self.assertEqual(self.check(Node("label")), [])


class SettledUnnamed(Patched):
    def asks(self, *answers):
        left = list(answers)
        self.patch("unnamed", lambda: left.pop(0) if len(left) > 1 else left[0])
        self.patch(
            "time", types.SimpleNamespace(monotonic=iter(range(100)).__next__, sleep=lambda _: None)
        )

    def test_a_name_that_arrives_late_is_not_reported(self):
        self.asks(["[text] at depth 3"], [])
        self.assertEqual(driver.settled_unnamed(timeout=5), [])

    def test_a_name_that_never_comes_is_reported(self):
        self.asks(["[text] at depth 3"])
        self.assertEqual(driver.settled_unnamed(timeout=5), ["[text] at depth 3"])


class Press(Patched):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.patch("OUT_DIR", tmp.name)
        self.patch("time", types.SimpleNamespace(sleep=lambda _: None, monotonic=lambda: 0.0))
        self.log = Path(tmp.name, "press-retries.log")

    def finds(self, *nodes):
        found = iter(nodes)
        self.looked = 0

        def wait_for(_):
            self.looked += 1
            return next(found)

        self.patch("wait_for", wait_for)

    def test_a_press_that_worked_is_not_repeated(self):
        live = Node()
        self.finds(live)
        driver.press("Remove Translation")
        self.assertEqual((live.presses, self.looked), (1, 1))
        self.assertFalse(self.log.exists())

    def test_a_press_on_a_replaced_widget_finds_it_again(self):
        dead, live = Node(alive=False), Node()
        self.finds(dead, live)
        driver.press("Remove Translation")
        self.assertEqual((dead.presses, live.presses, self.looked), (0, 1, 2))
        self.assertIn("activate:Remove Translation", self.log.read_text())

    def test_a_widget_that_never_takes_the_press_fails_by_name(self):
        self.finds(*[Node(alive=False) for _ in range(3)])
        with self.assertRaises(SystemExit) as stop:
            driver.press("Remove Translation")
        self.assertIn("'Remove Translation'", str(stop.exception))
        self.assertEqual(self.looked, 3)


class PressUntilGone(Press):
    def shows(self, *answers):
        """What a lookup of the button finds after each press: a node while it
        is there, None once it left."""
        seen = iter(answers)
        self.patch("find_spec", lambda _: next(seen))

    def test_a_press_that_took_effect_is_not_repeated(self):
        live = Node()
        self.finds(live)
        self.shows(live, None)
        driver.press_until_gone("Remove Translation")
        self.assertEqual((live.presses, self.looked), (1, 1))
        self.assertFalse(self.log.exists())

    def test_a_swallowed_press_is_pressed_again_and_logged(self):
        first, second = Node(), Node()
        self.finds(first, second)
        self.shows(*[first] * 40, None)
        driver.press_until_gone("Remove Translation")
        self.assertEqual((first.presses, second.presses), (1, 1))
        self.assertIn("press 1 of 3 took no effect", self.log.read_text())

    def test_a_button_that_never_goes_fails_by_name(self):
        nodes = [Node() for _ in range(3)]
        self.finds(*nodes)
        self.shows(*[nodes[0]] * 120)
        with self.assertRaises(SystemExit) as stop:
            driver.press_until_gone("Remove Translation")
        self.assertIn("'Remove Translation'", str(stop.exception))
        self.assertEqual([n.presses for n in nodes], [1, 1, 1])


class FailedStep(Patched):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.patch("OUT_DIR", tmp.name)
        self.tree = Path(tmp.name, "failed-tree.txt")
        self.patch("app", lambda: Node("application", name="Settings"))
        self.patch("walk", lambda root: [(root, 0), (Node("push button", name="Install"), 1)])

    def test_a_step_that_gives_up_keeps_the_tree_it_saw(self):
        def run_step(_):
            sys.exit("shot-driver: no showing widget named 'Remove' after 30.0s")

        self.patch("run_step", run_step)
        with self.assertRaises(SystemExit) as stop:
            driver.main(["waitfor:Remove"])
        self.assertIn("'Remove'", stop.exception.code)
        text = self.tree.read_text()
        self.assertIn("step 'waitfor:Remove'", text)
        self.assertIn("[push button] 'Install'", text)

    def test_steps_that_pass_keep_nothing(self):
        self.patch("run_step", lambda _: None)
        driver.main(["waitfor:Remove"])
        self.assertFalse(self.tree.exists())


class Toggle:
    """A radio: `click` is what the pointer does to it, `focus` whether it
    holds the focus afterwards."""

    def __init__(self, checked=False, focus=True):
        self.checked, self.focus = checked, focus

    def get_state_set(self):
        return self

    def contains(self, state):
        if getattr(self, "gone", False):
            raise RuntimeError("object gone")
        return self.checked if state == "CHECKED" else self.focus

    def get_name(self):
        return "Whisper"

    def get_role_name(self):
        return "radio button"


class ClickToggle(Patched):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.patch("OUT_DIR", tmp.name)
        self.log = Path(tmp.name, "press-retries.log")
        self.patch(
            "Atspi",
            types.SimpleNamespace(StateType=types.SimpleNamespace(CHECKED="CHECKED", FOCUSED="F")),
        )
        clock = itertools.count(step=0.2)
        self.patch(
            "time", types.SimpleNamespace(sleep=lambda _: None, monotonic=lambda: next(clock))
        )
        self.keys = []
        self.patch(
            "subprocess",
            types.SimpleNamespace(run=lambda argv, **_: self.keys.append(argv[-1])),
        )

    def click(self, node, effect):
        def x_click(n):
            effect(n)
            return True

        self.patch("x_click", x_click)
        driver.click_toggle(node)

    def test_a_click_that_toggles_gets_no_key(self):
        def toggles(n):
            n.checked = True

        self.click(Toggle(), toggles)
        self.assertEqual(self.keys, [])
        self.assertFalse(self.log.exists())

    def test_a_click_that_only_focused_the_radio_gets_space(self):
        self.click(Toggle(focus=True), lambda n: None)
        self.assertEqual(self.keys, ["space"])
        self.assertIn("did not toggle it", self.log.read_text())

    def test_a_click_that_missed_altogether_gets_no_key(self):
        self.click(Toggle(focus=False), lambda n: None)
        self.assertEqual(self.keys, [])

    def test_a_popover_closed_by_the_choice_gets_no_key(self):
        def closes(n):
            n.gone = True

        self.click(Toggle(), closes)
        self.assertEqual(self.keys, [])


class FailedOffer(unittest.TestCase):
    def shown(self, *names):
        self.saved = (driver.find_spec, driver.wait_for)
        driver.find_spec = lambda spec: spec if spec in names else None
        driver.wait_for = lambda spec, **_: spec if spec in names else sys.exit("no " + spec)
        self.addCleanup(
            lambda: (
                setattr(driver, "find_spec", self.saved[0]),
                setattr(driver, "wait_for", self.saved[1]),
            )
        )

    def test_a_run_that_finished_has_nothing_to_press(self):
        self.shown("Done")
        self.assertIsNone(driver.failed_offer("5:Done|Install=failed"))

    def test_an_offer_with_its_failure_is_pressed(self):
        self.shown("Install", "failed")
        self.assertEqual(driver.failed_offer("5:Done|Install=failed"), "Install")

    def test_an_offer_without_a_failure_is_a_failure(self):
        self.shown("Install")
        with self.assertRaises(SystemExit):
            driver.failed_offer("5:Done|Install=failed")

    def test_a_run_that_never_ends_fails(self):
        self.shown()
        with self.assertRaises(SystemExit):
            driver.failed_offer("0.3:Done|Install=failed")


class Burst(Patched):
    def run_burst(self, showing):
        shots = []
        self.patch("find", lambda name: name if name in showing else None)
        self.patch("OUT_DIR", "/out")
        saved = (driver.subprocess.run, driver.time.sleep)
        driver.subprocess.run = lambda cmd, **_: shots.append(cmd[-1])
        driver.time.sleep = lambda _: None
        self.addCleanup(setattr, driver.subprocess, "run", saved[0])
        self.addCleanup(setattr, driver.time, "sleep", saved[1])
        return shots

    def test_the_page_that_says_failed_ends_the_burst_at_once(self):
        shots = self.run_burst(("failed",))
        with self.assertRaises(SystemExit) as why:
            driver.burst("p:5:900:Done=failed")
        self.assertIn("'failed'", str(why.exception))
        self.assertEqual(len(shots), 1)

    def test_the_page_that_shows_done_ends_it_with_a_last_shot(self):
        shots = self.run_burst(("Done",))
        driver.burst("p:5:900:Done=failed")
        self.assertEqual(len(shots), 2)

    def test_a_burst_without_a_failure_name_is_as_before(self):
        shots = self.run_burst(("Done",))
        driver.burst("p:5:900:Done")
        self.assertEqual(len(shots), 2)


class Settle(Patched):
    """settle waits for the page to stop changing, and no longer than asked."""

    def run_settle(self, signatures, limit):
        clock = itertools.count(0.0, 0.1)
        slept = []
        seen = iter(signatures)
        self.patch(
            "time",
            types.SimpleNamespace(monotonic=lambda: next(clock), sleep=slept.append),
        )
        self.patch("tree_signature", lambda: next(seen, "last"))
        driver.settle(limit)
        return len(slept)

    def test_a_page_that_does_not_change_is_done_after_the_quiet_time(self):
        self.assertLess(self.run_settle(["a"] * 100, limit=30), 8)

    def test_a_page_that_keeps_changing_is_waited_for_up_to_the_limit(self):
        polls = self.run_settle(list(range(1000)), limit=3)
        self.assertGreaterEqual(polls, 8)

    def test_a_widget_that_vanishes_mid_walk_is_not_a_crash(self):
        # atspi says either, by whether the object or only its interface went.
        for message in (
            "atspi_error: Object does not exist at path /a11y/1",
            "atspi_error: No such interface org.a11y.atspi.Accessible on object",
        ):

            class Gone:
                def __init__(self, message):
                    self.message = message

                def get_state_set(self):
                    raise RuntimeError(self.message)

                def get_role_name(self):
                    raise RuntimeError(self.message)

            gone = [(Gone(message), 0)]
            with self.subTest(message=message):
                self.patch("walk", lambda _, gone=gone: gone)
                self.patch("app", lambda: None)
                self.assertEqual(driver.tree_signature(), [])

    def test_a_child_that_vanishes_is_skipped_by_the_walk(self):
        class Parent:
            def get_child_count(self):
                return 2

            def get_child_at_index(self, _):
                raise RuntimeError("Object does not exist")

        self.assertEqual([depth for _, depth in driver.walk(Parent())], [0])

    def test_a_walk_that_fails_counts_as_not_settled_yet(self):
        calls = iter([RuntimeError("Object does not exist")] + ["a"] * 50)

        def signature():
            value = next(calls)
            if isinstance(value, Exception):
                raise value
            return value

        clock = itertools.count(0.0, 0.1)
        self.patch(
            "time",
            types.SimpleNamespace(monotonic=lambda: next(clock), sleep=lambda _: None),
        )
        self.patch("tree_signature", signature)
        driver.settle(30)

    def test_a_page_that_settles_late_waits_for_it(self):
        polls = self.run_settle(list(range(10)) + ["end"] * 50, limit=30)
        self.assertGreaterEqual(polls, 10)
        self.assertLess(polls, 40)


if __name__ == "__main__":
    unittest.main()
