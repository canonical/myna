#!/usr/bin/env python3
"""Print the text of every label the application named like argv[1] shows."""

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


desktop = Atspi.get_desktop(0)
for i in range(desktop.get_child_count()):
    app = desktop.get_child_at_index(i)
    if app is None or sys.argv[1].lower() not in (app.get_name() or "").lower():
        continue
    for node in walk(app):
        if node.get_role_name() == "label" and node.get_name():
            sys.stdout.write(node.get_name() + "\n")
