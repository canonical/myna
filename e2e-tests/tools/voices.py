#!/usr/bin/python3 -I
"""Print the voices a connected myna-piper answers with, one id a line."""

import json
import socket

PATH = "/var/snap/myna-piper/common/share/provider/voice.sock"

with socket.socket(socket.AF_UNIX) as sock:
    sock.settimeout(10)
    sock.connect(PATH)
    sock.sendall(b'{"op": "voices"}\n')
    for voice in json.loads(sock.makefile("rb").readline())["voices"]:
        print(voice["id"])
