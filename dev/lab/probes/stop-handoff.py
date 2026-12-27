#!/usr/bin/env python3
"""Stop on a file job against a running Whisper server: how long the commit
with drop_queued takes to be read while a decode runs, and how late the
event loop answers pings meanwhile. Usage: stop-handoff.py SOCKET WAV SECONDS"""

import asyncio
import json
import socket
import sys
import time
import wave

try:
    from websockets.asyncio.client import unix_connect
except ImportError:  # websockets before 13 (Ubuntu 24.04)
    from websockets.client import unix_connect

from myna.core import AudioFormat, SessionConfig
from myna.core import wire_ie115 as w

path, wav, seconds = sys.argv[1], sys.argv[2], float(sys.argv[3])
with wave.open(wav) as src:
    frames = src.readframes(src.getnframes())
pcm = frames
FRAME = 3200
FILE_SECONDS = 900  # a fifteen-minute file, sent as fast as the server reads


async def main() -> None:
    sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    sock.setsockopt(socket.SOL_SOCKET, socket.SO_SNDBUF, 4096)
    sock.connect(path)
    ws = await unix_connect(sock=sock, ping_interval=None, compression=None)
    await ws.recv()
    config = SessionConfig(audio_format=AudioFormat(sample_rate_hz=16_000))
    await ws.send(
        json.dumps({"type": w.SESSION_UPDATE, "session": w.session_config_to_ie115(config)})
    )
    await ws.recv()
    events: list[tuple[float, str]] = []
    t0 = time.monotonic()

    async def read() -> None:
        async for message in ws:
            if isinstance(message, str):
                events.append((time.monotonic(), json.loads(message)["type"]))

    reader = asyncio.create_task(read())
    lags: list[tuple[float, float]] = []

    async def pinger() -> None:
        while True:
            start = time.monotonic()
            await (await ws.ping())
            lags.append((start - t0, time.monotonic() - start))
            await asyncio.sleep(0.1)

    pinging = asyncio.create_task(pinger())
    sent = 0

    async def feed() -> None:
        nonlocal sent
        while sent < FILE_SECONDS * 32000:
            for i in range(0, len(pcm), FRAME):
                await ws.send(pcm[i : i + FRAME])
                sent += FRAME
        # The client sends the end of a file it has sent whole, and a Stop
        # that comes later has only the clear to say it with.
        await ws.send(json.dumps({"type": w.INPUT_AUDIO_COMMIT}))

    feeding = asyncio.create_task(feed())
    await asyncio.sleep(seconds)
    t_stop = time.monotonic()
    feeding.cancel()
    await ws.send(json.dumps({"type": "input_audio_buffer.clear"}))
    t_sent = time.monotonic()
    while not any(kind == w.TRANSCRIPTION_COMPLETED for _, kind in events):
        if time.monotonic() - t_stop > 90:
            break
        await asyncio.sleep(0.05)
    done = [t for t, kind in events if kind == w.TRANSCRIPTION_COMPLETED]
    t_done = done[0] if done else time.monotonic()
    pinging.cancel()
    slow = [(round(t - (t_stop - t0), 1), round(r, 1)) for t, r in lags if r > 0.2]
    sys.stdout.write(f"slow pings (s relative to stop, rtt s): {slow}\n")
    rtts = sorted(r for _, r in lags)
    sys.stdout.write(
        f"clear_send={t_sent - t_stop:.2f}s stop_to_completed={t_done - t_stop:.2f}s"
        f"{'' if done else ' (NEVER, gave up at 90 s)'} audio_sent={sent / 32000:.0f}s "
        f"ping_n={len(rtts)} ping_max={rtts[-1] * 1000:.0f}ms\n"
    )
    reader.cancel()


asyncio.run(main())
