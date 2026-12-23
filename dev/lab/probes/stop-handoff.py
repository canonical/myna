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

from websockets.asyncio.client import unix_connect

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
        await asyncio.sleep(3600)

    feeding = asyncio.create_task(feed())
    await asyncio.sleep(seconds)
    t_commit = time.monotonic()
    feeding.cancel()
    await ws.send(json.dumps({"type": w.INPUT_AUDIO_COMMIT, "drop_queued": True}))
    t_sent = time.monotonic()
    while not any(kind == w.INPUT_AUDIO_COMMITTED for _, kind in events):
        await asyncio.sleep(0.01)
    t_committed = next(t for t, kind in events if kind == w.INPUT_AUDIO_COMMITTED)
    while not any(kind == w.TRANSCRIPTION_COMPLETED for _, kind in events):
        await asyncio.sleep(0.05)
    t_done = next(t for t, kind in events if kind == w.TRANSCRIPTION_COMPLETED)
    pinging.cancel()
    slow = [(round(t - (t_commit - t0), 1), round(r, 1)) for t, r in lags if r > 0.2]
    sys.stdout.write(f"slow pings (s relative to commit, rtt s): {slow}\n")
    rtts = sorted(r for _, r in lags)
    sys.stdout.write(
        f"commit_send={t_sent - t_commit:.2f}s committed={t_committed - t_commit:.2f}s "
        f"completed={t_done - t_commit:.2f}s audio_sent={sent / 32000:.0f}s "
        f"ping_n={len(rtts)} ping_median={rtts[len(rtts) // 2] * 1000:.0f}ms "
        f"ping_max={rtts[-1] * 1000:.0f}ms\n"
    )
    reader.cancel()


asyncio.run(main())
