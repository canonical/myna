#!/usr/bin/env python3
"""An absolute pointer on the VM's real seat (uinput), for lab probes.

Run as root: pointer.py FIFO WIDTH HEIGHT. Reads lines from FIFO:
`move X Y`, `down`, `up`, in screen pixels.
"""

import fcntl
import os
import struct
import sys
import time

EV_SYN, EV_KEY, EV_ABS = 0, 1, 3
BTN_LEFT, BTN_RIGHT = 0x110, 0x111
UI_SET_EVBIT, UI_SET_KEYBIT, UI_SET_ABSBIT = 0x40045564, 0x40045565, 0x40045567
UI_ABS_SETUP, UI_DEV_SETUP, UI_DEV_CREATE = 0x401C5504, 0x405C5503, 0x5501


def main() -> None:
    """Create the device, then replay the FIFO's commands forever."""
    fifo, width, height = sys.argv[1], int(sys.argv[2]), int(sys.argv[3])
    fd = os.open("/dev/uinput", os.O_WRONLY)
    for request, value in (
        (UI_SET_EVBIT, EV_KEY),
        (UI_SET_EVBIT, EV_ABS),
        (UI_SET_KEYBIT, BTN_LEFT),
        (UI_SET_KEYBIT, BTN_RIGHT),
        (UI_SET_ABSBIT, 0),
        (UI_SET_ABSBIT, 1),
    ):
        fcntl.ioctl(fd, request, value)
    for axis, top in ((0, width - 1), (1, height - 1)):
        fcntl.ioctl(fd, UI_ABS_SETUP, struct.pack("<H2xiiiiii", axis, 0, 0, top, 0, 0, 0))
    fcntl.ioctl(fd, UI_DEV_SETUP, struct.pack("<HHHH80sI", 3, 0x1234, 0x9999, 1, b"lab pointer", 0))
    fcntl.ioctl(fd, UI_DEV_CREATE)

    def send(*events: tuple[int, int, int]) -> None:
        for kind, code, value in (*events, (EV_SYN, 0, 0)):
            os.write(fd, struct.pack("<qqHHi", 0, 0, kind, code, value))

    time.sleep(2)
    sys.stdout.write("ready\n")
    sys.stdout.flush()
    while True:
        with open(fifo) as commands:
            for line in commands:
                word = line.split()
                if word[0] == "move":
                    send((EV_ABS, 0, int(word[1])), (EV_ABS, 1, int(word[2])))
                elif word[0] in {"down", "up"}:
                    send((EV_KEY, BTN_LEFT, int(word[0] == "down")))
                time.sleep(0.03)


main()
