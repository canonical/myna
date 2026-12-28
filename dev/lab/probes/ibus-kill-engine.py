#!/usr/bin/env python3
"""An IBus engine with no Myna in it: register a component, become the global
engine, and SIGKILL ourselves DELAY milliseconds later.

    ibus-kill-engine.py DELAY_MS [term]

Dies by SIGKILL, or SIGTERM with `term`.
"""

import importlib
import os
import signal
import sys

import gi

gi.require_version("IBus", "1.0")
GLib = importlib.import_module("gi.repository.GLib")
IBus = importlib.import_module("gi.repository.IBus")

NAME = "repro-stt"
IBus.init()
bus = IBus.Bus()
loop = GLib.MainLoop()


class Engine(IBus.Engine):
    pass


factory = IBus.Factory.new(bus.get_connection())
factory.add_engine(NAME, Engine.__gtype__)
desc = IBus.EngineDesc.new(NAME, "Repro", "Repro", "en", "GPL", "x", "", "us")
component = IBus.Component.new(
    "com.example.Repro", "repro", "1.0", "GPL", "x", "", "", "repro"
)
component.add_engine(desc)
bus.register_component(component)
bus.request_name("com.example.Repro", 0)


def killed() -> bool:
    os.kill(os.getpid(), signal.SIGTERM if sys.argv[2:] == ["term"] else signal.SIGKILL)
    return False


def switched(bus_, result, _data):
    try:
        print(
            "global engine set:",
            bus_.set_global_engine_async_finish(result),
            flush=True,
        )
    except GLib.Error as e:
        print("set_global_engine failed:", e, flush=True)


bus.set_global_engine_async(NAME, 2000, None, switched, None)
GLib.timeout_add(int(sys.argv[1]), killed)
loop.run()
