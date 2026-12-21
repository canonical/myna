#!/usr/bin/env python3
"""Fake providers for the lab probe (live.sh): standard library only.

    fake.py speech SOCKET   a speech model: says "hello" at the first audio and
                            " world" at the end of audio (a committed segment
                            after a guess, like a streaming model)
    fake.py voice SOCKET    a voice: one English voice, a tone for any text
"""

import base64
import hashlib
import json
import math
import os
import re
import socket
import struct
import sys
import threading

GUID = b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11"
DELTA = "conversation.item.input_audio_transcription.delta"
COMPLETED = "conversation.item.input_audio_transcription.completed"


class Conn:
    def __init__(self, sock):
        self.sock, self.buf = sock, b""

    def need(self, n):
        while len(self.buf) < n:
            more = self.sock.recv(65536)
            if not more:
                raise EOFError
            self.buf += more
        out, self.buf = self.buf[:n], self.buf[n:]
        return out

    def until(self, marker):
        while marker not in self.buf:
            more = self.sock.recv(65536)
            if not more:
                raise EOFError
            self.buf += more
        head, _, self.buf = self.buf.partition(marker)
        return head

    def frame(self):
        b0, b1 = self.need(2)
        n = b1 & 0x7F
        if n == 126:
            n = struct.unpack(">H", self.need(2))[0]
        elif n == 127:
            n = struct.unpack(">Q", self.need(8))[0]
        mask = self.need(4) if b1 & 0x80 else None
        data = self.need(n)
        if mask:
            data = bytes(b ^ mask[i % 4] for i, b in enumerate(data))
        return b0 & 0x0F, data

    def send(self, value):
        data = json.dumps(value).encode()
        head = b"\x81"
        if len(data) < 126:
            head += bytes([len(data)])
        else:
            head += b"\x7e" + struct.pack(">H", len(data))
        self.sock.sendall(head + data)


def speech(sock):
    c = Conn(sock)
    request = c.until(b"\r\n\r\n")
    key = re.search(rb"sec-websocket-key: *(\S+)", request, re.I).group(1)
    accept = base64.b64encode(hashlib.sha1(key + GUID).digest())
    sock.sendall(
        b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\n"
        b"Connection: Upgrade\r\nSec-WebSocket-Accept: " + accept + b"\r\n\r\n"
    )
    c.send({"type": "session.created", "session": {}})
    first = True
    try:
        while True:
            opcode, data = c.frame()
            if opcode == 8:
                return
            if opcode == 2 and first:
                first = False
                c.send({"type": DELTA, "delta": "wor", "disposition": "unstable"})
                c.send({"type": DELTA, "delta": "hello"})
            elif opcode == 1:
                kind = json.loads(data)["type"]
                if kind == "capabilities.query":
                    c.send({"type": "capabilities", "data": {}})
                elif kind == "session.update":
                    c.send({"type": "status", "state": "ready"})
                elif kind == "input_audio_buffer.commit":
                    c.send({"type": DELTA, "delta": " world"})
                    c.send({"type": COMPLETED, "transcript": "hello world"})
    except EOFError:
        pass


def voice(sock):
    c = Conn(sock)
    request = json.loads(c.until(b"\n"))
    if request["op"] == "voices":
        reply = {"protocol": "myna-voice-v1", "voices": [{"id": "amy", "language": "en-US", "name": "Amy"}]}
        sock.sendall(json.dumps(reply).encode() + b"\n")
        return
    rate, n = 22050, 11025
    tone = b"".join(struct.pack("<h", int(8000 * math.sin(i * 0.1))) for i in range(n))
    sock.sendall(json.dumps({"rate": rate}).encode() + b"\n")
    sock.sendall(json.dumps({"samples": n}).encode() + b"\n" + tone)
    sock.sendall(b'{"done": true}\n')


def main():
    kind, path = sys.argv[1:3]
    handler = {"speech": speech, "voice": voice}[kind]
    if os.path.exists(path):
        os.unlink(path)
    server = socket.socket(socket.AF_UNIX)
    server.bind(path)
    server.listen(8)
    print("ready", flush=True)
    while True:
        conn, _ = server.accept()
        threading.Thread(target=lambda s=conn: (handler(s), s.close()), daemon=True).start()


main()
