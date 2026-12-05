#!/usr/bin/python3 -I
"""Share FILE with the myna daemon through the document portal, as Myna
Settings does for a picked file, and print the path the daemon opens.

Usage: grant-file.py FILE [JSON]   (FILE is made empty if it is not there)
With JSON, prints it with @GRANT@ replaced by that path instead.
"""

import os
import sys

import gi

gi.require_version("Gio", "2.0")
from gi.repository import Gio, GLib  # noqa: E402


def main(path, text=None):
    open(path, "a", encoding="utf-8").close()
    fd = os.open(path, os.O_PATH | os.O_CLOEXEC)
    fds = Gio.UnixFDList.new()
    index = fds.append(fd)
    bus = Gio.bus_get_sync(Gio.BusType.SESSION)
    reply, _ = bus.call_with_unix_fd_list_sync(
        "org.freedesktop.portal.Documents",
        "/org/freedesktop/portal/documents",
        "org.freedesktop.portal.Documents",
        "AddFull",
        GLib.Variant("(ahusas)", ([index], 3, "snap.myna", ["read", "write"])),
        None,
        Gio.DBusCallFlags.NONE,
        -1,
        fds,
        None,
    )
    ids, extra = reply.unpack()
    mount = bytes(extra["mountpoint"]).rstrip(b"\0").decode()
    granted = f"{mount}/{ids[0]}/{os.path.basename(path)}"
    print(text.replace("@GRANT@", granted) if text else granted)


if __name__ == "__main__":
    main(*sys.argv[1:3])
