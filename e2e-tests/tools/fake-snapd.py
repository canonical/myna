"""A stand-in for snapd's socket, for the suites that need a refresh held back.

    fake-snapd.py SOCKET

Answers GET /v2/snaps/myna as snapd does while an auto-refresh waits for the
snap's apps to quit (a `refresh-inhibit`) when the file SOCKET.held exists,
and as it does with nothing waiting when it does not. Touch and remove the
file to hold and release the refresh.
"""

import json
import os
import socketserver
import sys


class Snapd(socketserver.StreamRequestHandler):
    def handle(self):
        self.rfile.readline()
        while self.rfile.readline().strip():
            pass
        result = {"name": "myna", "status": "active"}
        if os.path.exists(self.server.server_address + ".held"):
            result["refresh-inhibit"] = {"proceed-time": "2027-01-10T00:00:00Z"}
        body = json.dumps({"type": "sync", "status-code": 200, "result": result}).encode()
        self.wfile.write(b"HTTP/1.0 200 OK\r\nContent-Type: application/json\r\n\r\n" + body)


if __name__ == "__main__":
    path = sys.argv[1]
    if os.path.exists(path):
        os.unlink(path)
    with socketserver.UnixStreamServer(path, Snapd) as server:
        server.serve_forever()
