#!/usr/bin/python3 -I
"""What the daemon answered to each `PreviewSounds SET` call in a
`dbus-monitor --session` capture: "ok" for a method return, else the error
name. One answer per line, in call order; none for a call that has no reply
yet. Usage: preview-reply.py CAPTURE SET"""

import re
import sys
from pathlib import Path


def blocks(text):
    block = []
    for line in text.splitlines():
        if line and not line[0].isspace() and block:
            yield block
            block = []
        if line:
            block.append(line)
    if block:
        yield block


def answers(text, wanted):
    asked, replies = {}, {}
    for block in blocks(text):
        head = block[0]
        serial = re.search(r"\bserial=(\d+)", head)
        reply = re.search(r"\breply_serial=(\d+)", head)
        sender = re.search(r"\bsender=(\S+)", head)
        if head.startswith("method call") and "member=PreviewSounds" in head:
            arg = next(
                (m.group(1) for b in block[1:] if (m := re.match(r'\s*string "(.*)"$', b))),
                None,
            )
            if arg == wanted and serial and sender:
                asked[(sender.group(1), serial.group(1))] = len(asked)
        elif reply and head.startswith(("method return", "error")):
            dest = re.search(r"destination=(\S+)", head)
            name = re.search(r"error_name=(\S+)", head)
            if dest:
                replies[(dest.group(1), reply.group(1))] = name.group(1) if name else "ok"
    return [replies[key] for key in sorted(asked, key=asked.get) if key in replies]


if __name__ == "__main__":
    capture = Path(sys.argv[1]).read_text(encoding="utf-8", errors="replace")
    print("\n".join(answers(capture, sys.argv[2])))
