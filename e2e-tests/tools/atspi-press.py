#!/usr/bin/python3 -I
"""Press the showing button NAME in any application, by its accessible name:
what a screen reader user would do. Usage: atspi-press.py [--at] NAME
With --focus, give the button the keyboard focus and press nothing: the way
to a button the toolkit gives no action (the shell's), then Enter.
With --at, print the button's centre on the screen ("X Y") and press nothing,
for a button that has no action (the shell's) and a real pointer to click."""

import sys

import gi

gi.require_version("Atspi", "2.0")
from gi.repository import Atspi  # noqa: E402


def walk(node):
    yield node
    for i in range(node.get_child_count()):
        try:
            child = node.get_child_at_index(i)
        except Exception:
            continue
        if child:
            yield from walk(child)


args = [a for a in sys.argv[1:] if not a.startswith("--")]
where = "--at" in sys.argv
focus = "--focus" in sys.argv
desktop = Atspi.get_desktop(0)
for i in range(desktop.get_child_count()):
    app = desktop.get_child_at_index(i)
    for node in walk(app):
        if (
            node.get_name() == args[0]
            and node.get_role_name() in ("push button", "button")
            and node.get_state_set().contains(Atspi.StateType.SHOWING)
        ):
            if where:
                box = node.get_extents(Atspi.CoordType.SCREEN)
                print(box.x + box.width // 2, box.y + box.height // 2)
                sys.exit(0)
            if focus:
                node.get_component_iface().grab_focus()
                print(f"focused {args[0]!r} in {app.get_name()}")
                sys.exit(0)
            action = node.get_action_iface()
            if action is None or action.get_n_actions() == 0 or not action.do_action(0):
                # The shell's buttons carry an Action interface with no action.
                print(f"{args[0]!r} in {app.get_name()} has no action ({node.get_interfaces()})")
                sys.exit(2)
            print(f"pressed {args[0]!r} in {app.get_name()}")
            sys.exit(0)
print(f"no showing button {args[0]!r}")
sys.exit(1)
