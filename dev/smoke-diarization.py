#!/usr/bin/env python3
"""Ask an installed myna-diarization snap who spoke, over its socket.

    sudo uv run --frozen --project server python dev/smoke-diarization.py

The snap and its component are installed (snaps.yml does that); this speaks
myna-diarization-v1 to the confined daemon: one recording of one speaker,
which must come back as speaker turns of a single speaker.
"""

from __future__ import annotations

import asyncio
import json
import sys
import time
import wave
from pathlib import Path

from websockets.asyncio.client import unix_connect

SOCKET = "/var/snap/myna-diarization/common/share/provider/diarization.sock"
CLIP = Path(__file__).resolve().parent.parent / "server/src/myna/server/npu_known_answer.wav"


async def turns(pcm: bytes) -> list[dict]:
    deadline = time.monotonic() + 60
    while True:
        try:
            ws = await unix_connect(SOCKET)
            break
        except OSError:
            if time.monotonic() > deadline:
                raise
            await asyncio.sleep(1)
    async with ws:
        start = {"type": "session.start", "mode": "offline", "sample_rate_hz": 16000}
        await ws.send(json.dumps(start))
        await ws.send(pcm)
        await ws.send(json.dumps({"type": "audio.commit"}))
        while True:
            message = json.loads(await asyncio.wait_for(ws.recv(), 90))
            print(json.dumps(message))
            if message["type"] == "error":
                raise SystemExit("FAIL: the provider reported an error")
            if message["type"] == "done":
                return message["turns"]


def main() -> int:
    with wave.open(str(CLIP)) as clip:
        pcm = clip.readframes(clip.getnframes())
    found = asyncio.run(turns(pcm))
    if not found or len({turn["speaker"] for turn in found}) != 1:
        print(f"FAIL: expected one speaker, got {found}")
        return 1
    print("ok")
    return 0


if __name__ == "__main__":
    sys.exit(main())
