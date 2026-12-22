#!/usr/bin/env python3
"""Print the text of every label the application named like argv[1] shows.

With --by-window, one line for each of its windows: the labels joined by " | ".
"""

import importlib
import sys

import gi

gi.require_version("Atspi", "2.0")
Atspi = importlib.import_module("gi.repository.Atspi")


def walk(node):
    yield node
    for i in range(node.get_child_count()):
        child = node.get_child_at_index(i)
        if child is not None:
            yield from walk(child)


def labels(node):
    return [n.get_name() for n in walk(node) if n.get_role_name() == "label" and n.get_name()]


by_window = "--by-window" in sys.argv
desktop = Atspi.get_desktop(0)
for i in range(desktop.get_child_count()):
    app = desktop.get_child_at_index(i)
    if app is None or sys.argv[1].lower() not in (app.get_name() or "").lower():
        continue
    if by_window:
        for j in range(app.get_child_count()):
            window = app.get_child_at_index(j)
            if window is not None:
                sys.stdout.write(" | ".join(labels(window)) + "\n")
    else:
        for name in labels(app):
            sys.stdout.write(name + "\n")
