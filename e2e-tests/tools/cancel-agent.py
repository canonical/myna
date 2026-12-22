#!/usr/bin/python3
"""A polkit authentication agent for one process that dismisses every prompt.

Usage: cancel-agent.py [--hold] PID

With --hold the prompt is never answered, as one on a screen nobody watches.

Answers BeginAuthentication with org.freedesktop.PolicyKit1.Error.Cancelled,
which polkitd records as the user dismissing the dialog; snapd then fails the
request with kind "auth-cancelled", exactly as when a user presses Cancel.
"""

import sys

from gi.repository import Gio, GLib

HOLD = "--hold" in sys.argv
PID = int(sys.argv[-1])
PATH = "/com/canonical/Myna/ShotCancelAgent"

XML = """
<node>
  <interface name="org.freedesktop.PolicyKit1.AuthenticationAgent">
    <method name="BeginAuthentication">
      <arg type="s" direction="in"/><arg type="s" direction="in"/>
      <arg type="s" direction="in"/><arg type="a{ss}" direction="in"/>
      <arg type="s" direction="in"/><arg type="a(sa{sv})" direction="in"/>
    </method>
    <method name="CancelAuthentication"><arg type="s" direction="in"/></method>
  </interface>
</node>
"""


def say(line):
    sys.stdout.write(line + "\n")
    sys.stdout.flush()


def start_time(pid):
    with open(f"/proc/{pid}/stat") as f:
        return int(f.read().rsplit(")", 1)[1].split()[19])


HELD = []


def on_call(_conn, _sender, _path, _iface, method, params, invocation):
    if method == "BeginAuthentication" and HOLD:
        say(f"cancel-agent: holding {params[0]}")
        HELD.append(invocation)
    elif method == "BeginAuthentication":
        say(f"cancel-agent: dismissing {params[0]}")
        invocation.return_dbus_error(
            "org.freedesktop.PolicyKit1.Error.Cancelled", "dismissed by e2e"
        )
    else:
        invocation.return_value(None)


bus = Gio.bus_get_sync(Gio.BusType.SYSTEM)
node = Gio.DBusNodeInfo.new_for_xml(XML)
bus.register_object(PATH, node.interfaces[0], on_call, None, None)
subject = (
    "unix-process",
    {"pid": GLib.Variant("u", PID), "start-time": GLib.Variant("t", start_time(PID))},
)
bus.call_sync(
    "org.freedesktop.PolicyKit1",
    "/org/freedesktop/PolicyKit1/Authority",
    "org.freedesktop.PolicyKit1.Authority",
    "RegisterAuthenticationAgent",
    GLib.Variant("((sa{sv})ss)", (subject, "en_US.UTF-8", PATH)),
    None,
    Gio.DBusCallFlags.NONE,
    -1,
    None,
)
say(f"cancel-agent: registered for pid {PID}")
GLib.MainLoop().run()
