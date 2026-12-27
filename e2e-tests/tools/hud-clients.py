#!/usr/bin/python3 -I
"""How many HUD clients the daemon has, other than this process.

Prints the count on stdout. It asks the daemon's own D-Bus method:
RegisterClient replies with the number of registered clients, this
connection included, and UnregisterClient from the same connection takes
the probe back out, so the HUD's registration is read and not changed.

Usage: hud-clients.py
"""

import sys

from gi.repository import Gio, GLib

NAME = "com.canonical.Myna.Dictation"
PATH = "/com/canonical/Myna/Dictation"


def call(bus, method):
    reply = bus.call_sync(
        NAME, PATH, NAME, method, None, GLib.VariantType("(u)"), Gio.DBusCallFlags.NONE, 5000, None
    )
    return reply.unpack()[0]


def main():
    try:
        bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)
        counted = call(bus, "RegisterClient")
        call(bus, "UnregisterClient")
    except GLib.Error as err:
        print(f"hud-clients: {err.message}", file=sys.stderr)
        return 1
    print(counted - 1)
    return 0


if __name__ == "__main__":
    sys.exit(main())
