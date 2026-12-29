#!/usr/bin/env python3
"""A virtual keyboard for the e2e VM: presses key chords on the real seat.

The compositor (mutter, or Xorg through libinput/evdev) sees an ordinary
keyboard, so global shortcuts, focus and input methods behave as they do for a
person at the keys; neither X11 nor Wayland needs a special injector.

Run as root (needs /dev/uinput). Reads one chord per line from a FIFO, e.g.
`super+j` or `Escape`, and presses and releases it. `super+j@800` holds the
chord for 800 ms before releasing it. `click@X,Y` clicks the left button at
screen pixel X,Y (SCREEN=WxH, default 1280x800) through a second, absolute
pointer device: the way to reach a dialog the desktop draws itself. Prints `ready` once the
device exists and the compositor has had time to adopt it.

Usage: uinput-keys.py FIFO
"""

import fcntl
import os
import struct
import sys
import time

# linux/input-event-codes.h
KEYS = {
    "escape": 1,
    "enter": 28,
    "ctrl": 29,
    "shift": 42,
    "alt": 56,
    "space": 57,
    "up": 103,
    "left": 105,
    "right": 106,
    "down": 108,
    "super": 125,
    "tab": 15,
    "backspace": 14,
    "slash": 53,
    "dot": 52,
    "minus": 12,
    **{c: code for c, code in zip("1234567890", range(2, 12), strict=True)},
    **{c: code for c, code in zip("qwertyuiop", range(16, 26), strict=True)},
    **{c: code for c, code in zip("asdfghjkl", range(30, 39), strict=True)},
    **{c: code for c, code in zip("zxcvbnm", range(44, 51), strict=True)},
}
EV_SYN, EV_KEY = 0, 1
BUS_USB = 3

# _IOW('U', n, int) and friends from linux/uinput.h
UI_SET_EVBIT = 0x40045564
UI_SET_KEYBIT = 0x40045565
UI_DEV_CREATE = 0x5501
UI_DEV_DESTROY = 0x5502
UI_DEV_SETUP = 0x405C5503
UI_SET_ABSBIT = 0x40045567
UI_ABS_SETUP = 0x401C5504
EV_ABS = 3
ABS_X, ABS_Y = 0, 1
BTN_LEFT = 272
ABS_MAX = 65535


def emit(fd, etype, code, value):
    os.write(fd, struct.pack("llHHi", 0, 0, etype, code, value))


def click(pointer, spot):
    width, height = (int(n) for n in os.environ.get("SCREEN", "1280x800").split("x"))
    x, y = (int(n) for n in spot.split(","))
    emit(pointer, EV_ABS, ABS_X, x * ABS_MAX // (width - 1))
    emit(pointer, EV_ABS, ABS_Y, y * ABS_MAX // (height - 1))
    emit(pointer, EV_SYN, 0, 0)
    time.sleep(0.3)
    for value in (1, 0):
        emit(pointer, EV_KEY, BTN_LEFT, value)
        emit(pointer, EV_SYN, 0, 0)
        time.sleep(0.1)


def pointer_device():
    fd = os.open("/dev/uinput", os.O_WRONLY | os.O_NONBLOCK)
    fcntl.ioctl(fd, UI_SET_EVBIT, EV_KEY)
    fcntl.ioctl(fd, UI_SET_KEYBIT, BTN_LEFT)
    fcntl.ioctl(fd, UI_SET_EVBIT, EV_ABS)
    for axis in (ABS_X, ABS_Y):
        fcntl.ioctl(fd, UI_SET_ABSBIT, axis)
        fcntl.ioctl(fd, UI_ABS_SETUP, struct.pack("H2x6i", axis, 0, 0, ABS_MAX, 0, 0, 0))
    setup = struct.pack("HHHH80sI", BUS_USB, 0x1234, 0x5679, 1, b"myna-e2e-pointer", 0)
    fcntl.ioctl(fd, UI_DEV_SETUP, setup)
    fcntl.ioctl(fd, UI_DEV_CREATE)
    return fd


def press(fd, chord):
    chord, _, hold = chord.partition("@")
    codes = [KEYS[k.lower()] for k in chord.split("+")]
    for code in codes:
        emit(fd, EV_KEY, code, 1)
        emit(fd, EV_SYN, 0, 0)
        time.sleep(0.02)
    time.sleep(int(hold or 0) / 1000)
    for code in reversed(codes):
        emit(fd, EV_KEY, code, 0)
        emit(fd, EV_SYN, 0, 0)
        time.sleep(0.02)


def main(fifo):
    fd = os.open("/dev/uinput", os.O_WRONLY | os.O_NONBLOCK)
    fcntl.ioctl(fd, UI_SET_EVBIT, EV_KEY)
    for code in set(KEYS.values()):
        fcntl.ioctl(fd, UI_SET_KEYBIT, code)
    name = b"myna-e2e-keyboard"
    setup = struct.pack("HHHH80sI", BUS_USB, 0x1234, 0x5678, 1, name, 0)
    fcntl.ioctl(fd, UI_DEV_SETUP, setup)
    fcntl.ioctl(fd, UI_DEV_CREATE)
    pointer = pointer_device()
    try:
        # udev, libinput and the compositor adopt a new device asynchronously.
        time.sleep(1.5)
        print("ready", flush=True)
        # Read-write, so the FIFO always has a reader and never ends: closing
        # it at each writer's EOF and opening it again left a moment in which
        # the next writer found a reader and then lost it (SIGPIPE).
        with open(os.open(fifo, os.O_RDWR)) as f:
            for line in f:
                word = line.strip()
                if word.startswith("click@"):
                    click(pointer, word.removeprefix("click@"))
                elif word:
                    press(fd, word)
    finally:
        fcntl.ioctl(fd, UI_DEV_DESTROY)
        fcntl.ioctl(pointer, UI_DEV_DESTROY)


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    main(sys.argv[1])
