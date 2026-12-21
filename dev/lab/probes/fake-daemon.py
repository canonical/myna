#!/usr/bin/env python3
"""Fake Myna daemon for lab probes: one captions setup on the session bus.

`Say(n, title)` shows n speakers (99: no captions at all).
"""

import json
import sys

from gi.repository import Gio, GLib

NAME = "com.canonical.Myna.Dictation"
PATH = "/com/canonical/Myna/Dictation"
XML = f"""<node><interface name="{NAME}">
<property name="State" type="s" access="read"/>
<property name="StatusMessage" type="s" access="read"/>
<property name="HudStyle" type="s" access="read"/>
<property name="Captions" type="s" access="read"/>
<property name="CaptionsLook" type="s" access="read"/>
<property name="Activity" type="s" access="read"/>
<property name="Announcement" type="s" access="read"/>
<property name="DraftText" type="s" access="read"/>
<property name="DraftTail" type="s" access="read"/>
<method name="RegisterClient"><arg type="u" direction="out"/></method>
<method name="UnregisterClient"><arg type="u" direction="out"/></method>
<method name="Draft">
<arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="s" direction="in"/>
</method>
<method name="Say"><arg type="u" direction="in"/><arg type="s" direction="in"/></method>
</interface></node>"""
TITLE = "A talk with seven speakers"
NONE = 99


def captions(speakers: int, title: str) -> str:
    """The Captions property with `speakers` turns of the same sentence."""
    if speakers == NONE:
        return json.dumps({"captions": []})
    text, turns = "", []
    for i in range(1, speakers + 1):
        said = (
            "So I love the people of South Korea, and this is what speaker number "
            f"{i} has to say about it today. "
        )
        turns.append({"speaker": i, "start": len(text), "end": len(text) + len(said)})
        text += said
    caption = {
        "id": "a",
        "name": "Video",
        "source": "Firefox",
        "stream": title,
        "status": "listening",
        "text": text + "What But uh",
        "stable": len(text),
        "playing": True,
        "overlay": True,
        "turns": turns,
    }
    return json.dumps({"captions": [caption]})


PROPS = dict.fromkeys(
    [
        "State",
        "StatusMessage",
        "Activity",
        "Announcement",
        "CaptionsLook",
        "DraftText",
        "DraftTail",
    ],
    "",
) | {"State": "idle", "HudStyle": "bar", "Captions": captions(7, TITLE)}


def call(
    conn: Gio.DBusConnection,
    _sender: str,
    path: str,
    iface: str,
    method: str,
    params: GLib.Variant,
    invocation: Gio.DBusMethodInvocation,
) -> None:
    """Say changes the captions; the client registrations just answer."""
    if method == "Draft":
        state, text, tail = params.unpack()
        PROPS.update(State=state, StatusMessage="Listening", DraftText=text, DraftTail=tail)
        names = ("State", "StatusMessage", "DraftText", "DraftTail")
        changed = {k: GLib.Variant("s", PROPS[k]) for k in names}
        conn.emit_signal(
            None,
            path,
            "org.freedesktop.DBus.Properties",
            "PropertiesChanged",
            GLib.Variant("(sa{sv}as)", (iface, changed, [])),
        )
        invocation.return_value(None)
        return
    if method != "Say":
        invocation.return_value(GLib.Variant("(u)", (1,)))
        return
    speakers, title = params.unpack()
    PROPS["Captions"] = captions(speakers, title or TITLE)
    changed = {"Captions": GLib.Variant("s", PROPS["Captions"])}
    conn.emit_signal(
        None,
        path,
        "org.freedesktop.DBus.Properties",
        "PropertiesChanged",
        GLib.Variant("(sa{sv}as)", (iface, changed, [])),
    )
    invocation.return_value(None)


def get(*args: object) -> GLib.Variant:
    """Every property is a string."""
    return GLib.Variant("s", PROPS[str(args[4])])


def acquired(conn: Gio.DBusConnection, _name: str) -> None:
    """Serve the object once the bus is ours."""
    iface = Gio.DBusNodeInfo.new_for_xml(XML).interfaces[0]
    conn.register_object(PATH, iface, call, get, None)


def lost(*_args: object) -> None:
    """Another daemon owns the name: nothing to fake."""
    sys.exit("the bus name is taken: stop the real daemon first")


Gio.bus_own_name(Gio.BusType.SESSION, NAME, 0, acquired, None, lost)
GLib.MainLoop().run()
