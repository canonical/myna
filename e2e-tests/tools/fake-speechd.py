#!/usr/bin/env python3
"""A speech-dispatcher stand-in on its user socket, for the e2e VM.

Answers the SSIP commands the daemon sends and logs each one, with a time,
to LOG: `CMD <line>`, `DATA <line>` for the text of a SPEAK, `END` when it
is queued. Nothing is voiced; the log is the evidence.

Usage: fake-speechd.py SOCKET LOG
"""

import os
import socketserver
import sys
import time

SOCKET, LOG = sys.argv[1:3]


def log(text):
    with open(LOG, "a") as out:
        out.write(f"{time.time():.3f} {text}\n")


class Handler(socketserver.StreamRequestHandler):
    def reply(self, line):
        self.wfile.write(f"{line}\r\n".encode())

    def handle(self):
        data = False
        for raw in self.rfile:
            line = raw.decode().rstrip("\r\n")
            if data:
                if line == ".":
                    data = False
                    log("END")
                    self.reply("225-1")
                    self.reply("225 OK MESSAGE QUEUED")
                else:
                    log(f"DATA {line}")
                continue
            log(f"CMD {line}")
            if line.startswith("SET ") and "CLIENT_NAME" in line:
                self.reply("208 OK CLIENT NAME SET")
            elif line.startswith("SET "):
                self.reply("210 OK SET")
            elif line == "SPEAK":
                data = True
                self.reply("230 OK RECEIVING DATA")
            elif line == "QUIT":
                self.reply("231 HAPPY HACKING")
                return
            else:
                self.reply("500 ERR UNKNOWN COMMAND")


os.makedirs(os.path.dirname(SOCKET), exist_ok=True)
if os.path.exists(SOCKET):
    os.unlink(SOCKET)
with socketserver.ThreadingUnixStreamServer(SOCKET, Handler) as server:
    log("READY")
    server.serve_forever()
