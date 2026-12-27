#!/usr/bin/env python3
"""A window with no text field in it, for the dictation e2e: what takes the
focus from the field app when a person opens another application.

Run in the autologin user's real graphical session, GTK4, in its own process
so killing it closes the window.

Usage: other-window.py
"""

import sys

import gi

gi.require_version("Gtk", "4.0")
from gi.repository import Gtk  # noqa: E402


def activate(app):
    window = Gtk.ApplicationWindow(application=app, title="Myna e2e other window")
    window.set_default_size(300, 120)
    window.set_child(Gtk.Label(label="no text field here"))
    window.present()


app = Gtk.Application(application_id="com.canonical.Myna.E2eOther")
app.connect("activate", activate)
sys.exit(app.run([sys.argv[0]]))
