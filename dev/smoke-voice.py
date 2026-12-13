#!/usr/bin/env python3
"""Ask an installed myna-piper snap to speak, over its socket.

    sudo python3 -I dev/smoke-voice.py

The snap and at least one voice component are installed (snaps.yml does
that); this speaks myna-voice-v1 to the confined daemon the way the Myna
daemon does: the installed voices, then a sentence in each, which must come
back as audible speech of a plausible length.
"""

from __future__ import annotations

import array
import json
import socket
import sys
import time
from typing import IO

PATH = "/var/snap/myna-piper/common/share/provider/voice.sock"
SENTENCES = {
    "en": "Good morning. How are you today?",
    "es": "Buenos días. ¿Cómo está usted?",
    "de": "Guten Morgen. Wie geht es Ihnen heute?",
    "fr": "Bonjour. Comment allez-vous aujourd'hui ?",
    "it": "Buongiorno. Come sta oggi?",
    "pt": "Bom dia. Como você está hoje?",
    "ru": "Доброе утро. Как вы себя чувствуете сегодня?",
}


def connect(request: dict) -> IO[bytes]:
    sock = socket.socket(socket.AF_UNIX)
    sock.settimeout(120)
    sock.connect(PATH)
    sock.sendall(json.dumps(request).encode() + b"\n")
    reply = sock.makefile("rb")
    sock.close()
    return reply


def line(reply: IO[bytes]) -> dict:
    answer = json.loads(reply.readline())
    if "error" in answer:
        sys.exit(f"smoke-voice: {answer['error']}")
    return answer


def voices() -> list[dict]:
    # The daemon was just installed: its socket may be a moment away.
    for _ in range(60):
        try:
            with connect({"op": "voices"}) as reply:
                return line(reply)["voices"]
        except OSError:
            time.sleep(1)
    sys.exit(f"smoke-voice: nothing answers on {PATH}")


def speak(voice: str, text: str) -> tuple[float, int]:
    """The seconds of speech, and its peak."""
    with connect({"op": "speak", "voice": voice, "text": text}) as reply:
        rate = line(reply)["rate"]
        samples = array.array("h")
        while "done" not in (answer := line(reply)):
            samples.frombytes(reply.read(answer["samples"] * 2))
    return len(samples) / rate, max(map(abs, samples), default=0)


def main() -> int:
    installed = voices()
    if not installed:
        sys.exit("smoke-voice: no voice is installed")
    for voice in installed:
        text = SENTENCES[voice["language"].split("-")[0]]
        seconds, peak = speak(voice["id"], text)
        print(f"{voice['id']}: {seconds:.1f} s, peak {peak}")
        if not (1.0 <= seconds <= 8.0 and peak > 10000):
            sys.exit(f"smoke-voice: {voice['id']} did not speak the sentence")
    return 0


if __name__ == "__main__":
    sys.exit(main())
