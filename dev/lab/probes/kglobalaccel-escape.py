"""Lab helper: a dynamic KGlobalAccel component that asks for a bare Escape.

Registers component `myna-probe`, action `skip`, with Key_Escape, prints each
press it is told of for 12 s, then unregisters. Prints one line per step.
"""

import sys

from gi.repository import Gio, GLib

NAME, PATH = "org.kde.kglobalaccel", "/kglobalaccel"
IFACE = "org.kde.KGlobalAccel"


def say(*words: object) -> None:
    """One line, at once: the probe tails it."""
    sys.stdout.write(" ".join(str(w) for w in words) + "\n")
    sys.stdout.flush()


ESC = 0x01000000
ID = ["myna-probe", "skip", "Myna probe", "Skip the step"]


def main() -> None:
    """Register, listen, unregister."""
    bus = Gio.bus_get_sync(Gio.BusType.SESSION)

    def call(method: str, args: GLib.Variant | None, sig: str = "") -> GLib.Variant | None:
        return bus.call_sync(
            NAME, PATH, IFACE, method, args, GLib.VariantType(sig) if sig else None, 0, 5000
        )

    call("doRegister", GLib.Variant("(as)", (ID,)))
    say("doRegister ok")
    got = call("setShortcut", GLib.Variant("(asaiu)", (ID, [ESC], 2)), "(ai)")
    say("setShortcut ->", got.unpack())
    path = call("getComponent", GLib.Variant("(s)", ("myna-probe",)), "(o)").unpack()[0]
    say("component", path)

    def pressed(_c, _s, _p, _i, signal, params) -> None:
        say("signal", signal, params.unpack())

    bus.signal_subscribe(
        NAME, "org.kde.kglobalaccel.Component", "globalShortcutPressed", path, None, 0, pressed
    )
    bus.signal_subscribe(
        NAME, "org.kde.kglobalaccel.Component", "globalShortcutReleased", path, None, 0, pressed
    )
    say("ready")
    loop = GLib.MainLoop()
    GLib.timeout_add_seconds(int(sys.argv[1]) if len(sys.argv) > 1 else 12, loop.quit)
    loop.run()
    call("unRegister", GLib.Variant("(as)", (ID,)))
    say("unRegister ok")


main()
