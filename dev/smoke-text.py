#!/usr/bin/env python3
"""Ask an installed myna-text or myna-translation snap for work over its socket.

    sudo python3 -I dev/smoke-text.py text
    sudo python3 -I dev/smoke-text.py translation

The snap and the component under test are installed (snaps.yml does that);
this speaks myna-text-v1 to the confined daemon the way the Myna daemon does:
capabilities, then one request the model must answer with the right words.
"""

from __future__ import annotations

import json
import socket
import sys
import time

CASES = {
    "text": {
        "snap": "myna-text",
        "task": "text.cleanup",
        "model": "myna-disfluency-en",
        "params": {"language": "en"},
        "said": "Um so I I went to the uh the shop yesterday.",
        "check": lambda out: (
            "um" not in out.lower().split() and "uh" not in out.lower().split() and "shop" in out
        ),
    },
    "translation": {
        "snap": "myna-translation",
        "task": "text.translate",
        "model": None,
        "params": {"language": "en", "to": "fr"},
        "said": "Good morning, how are you?",
        "check": lambda out: "bonjour" in out.lower(),
    },
}


def call(path: str, request: dict, timeout: float) -> dict:
    with socket.socket(socket.AF_UNIX) as sock:
        sock.settimeout(timeout)
        sock.connect(path)
        sock.sendall(json.dumps(request).encode() + b"\n")
        reply = b""
        while not reply.endswith(b"\n"):
            chunk = sock.recv(65536)
            if not chunk:
                break
            reply += chunk
    return json.loads(reply)


def main() -> int:
    case = CASES.get(sys.argv[1] if len(sys.argv) == 2 else "")
    if case is None:
        print(__doc__, file=sys.stderr)
        return 2
    path = f"/var/snap/{case['snap']}/common/share/provider/text.sock"
    deadline = time.monotonic() + 60
    while True:
        try:
            caps = call(path, {"op": "capabilities"}, 30)
            break
        except OSError as error:
            if time.monotonic() > deadline:
                print(f"FAIL: no answer on {path}: {error}")
                return 1
            time.sleep(1)
    print(f"capabilities: {json.dumps(caps)[:600]}")
    if caps.get("protocol") != "myna-text-v1":
        print(f"FAIL: protocol {caps.get('protocol')!r}")
        return 1
    wanted = [
        m
        for m in caps["models"]
        if m["task"] == case["task"]
        and not m.get("install")
        and (case["model"] in (None, m["id"]))
        and all(v in m.get("covers", {}).get(k, []) for k, v in case["params"].items())
    ]
    if not wanted:
        print(f"FAIL: no installed {case['task']} model covers {case['params']}")
        return 1
    started = time.monotonic()
    reply = call(
        path,
        {
            "op": "run",
            "model": wanted[0]["id"],
            "task": case["task"],
            "params": case["params"],
            "text": case["said"],
            "deadline_ms": 60000,
        },
        90,
    )
    took = time.monotonic() - started
    out = reply.get("text") or ""
    print(f"{wanted[0]['id']}: {case['said']!r} -> {out!r} in {took:.1f} s")
    if reply.get("error") or not case["check"](out):
        print(f"FAIL: {reply}")
        return 1
    print("ok")
    return 0


if __name__ == "__main__":
    sys.exit(main())
