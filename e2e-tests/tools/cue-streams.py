#!/usr/bin/python3 -I
"""How many cue streams the daemon opened in a pw-mon capture.

The daemon plays every start, stop and error cue as a PipeWire output
stream whose node is named myna-cue (client/myna-audio/src/playback.rs),
which exists for a fraction of a second. pw-mon, left running, logs each
object as it is added; this counts the added nodes of that name from a byte
offset on, so a suite can show that a dictation played cues or played none.

Usage: cue-streams.py CAPTURE [FROM_BYTE]
"""

import re
import sys

BLOCK = re.compile(r"^(added|changed|removed):\s*$", re.M)
CUE = re.compile(r'node\.name = "myna-cue"')


def count(text):
    parts = BLOCK.split(text)
    return sum(
        1
        for kind, body in zip(parts[1::2], parts[2::2], strict=False)
        if kind == "added" and "PipeWire:Interface:Node" in body and CUE.search(body)
    )


def main(argv):
    if not 2 <= len(argv) <= 3:
        print(__doc__, file=sys.stderr)
        return 2
    with open(argv[1], "rb") as f:
        f.seek(int(argv[2]) if len(argv) == 3 else 0)
        text = f.read().decode("utf-8", "replace")
    print(count(text))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
