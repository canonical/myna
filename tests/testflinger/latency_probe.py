#!/usr/bin/env python3
"""Where the batch final latency goes on this machine (latency.sh).

Runs the tree's Parakeet adapter over FLEURS clips pushed at once, as the
bench's batch row does, with the language guard off, on, on with other
detector thread counts, and with an instant detector; and times the detector
and the clock speed alone. Meant to run under the snap's python with the
tree's ``server/src`` first on PYTHONPATH.
"""

from __future__ import annotations

import argparse
import asyncio
import json
import os
import statistics
import threading
import time
import wave
from pathlib import Path

import numpy as np

from myna.core import AudioFormat, PcmChunk, SessionConfig
from myna.core.events import TranscriptionDone
from myna.testbed import language_guard
from myna.testbed.language_guard import whisper_detector
from myna.testbed.parakeet import ParakeetAdapter

FORMAT = AudioFormat(sample_rate_hz=16_000, channels=1, sample_width_bytes=2)


def mhz() -> list[float]:
    out = []
    for line in Path("/proc/cpuinfo").read_text().splitlines():
        if line.startswith("cpu MHz"):
            out.append(float(line.split(":")[1]))
    return out


class Clock:
    """The busiest cores' mean clock over a stretch."""

    def __enter__(self) -> Clock:
        self.samples: list[float] = []
        self._stop = threading.Event()
        self._thread = threading.Thread(target=self._run)
        self._thread.start()
        return self

    def _run(self) -> None:
        while not self._stop.wait(0.1):
            seen = sorted(mhz(), reverse=True)
            self.samples.append(statistics.mean(seen[:8]))

    def __exit__(self, *exc: object) -> None:
        self._stop.set()
        self._thread.join()

    @property
    def mean(self) -> float:
        return statistics.mean(self.samples) if self.samples else 0.0


def load_clips(manifest: Path, category: str, limit: int) -> list[bytes]:
    clips = [c for c in json.loads(manifest.read_text())["clips"] if c["category"] == category]
    out = []
    for clip in clips[:limit]:
        with wave.open(str(manifest.parent / clip["path"])) as w:
            out.append(w.readframes(w.getnframes()))
    return out


async def one(adapter: ParakeetAdapter, pcm: bytes, paced: bool = False) -> float:
    done: asyncio.Future[float] = asyncio.get_running_loop().create_future()
    ended = [0.0]

    async def emit(event: object) -> None:
        if isinstance(event, TranscriptionDone) and not done.done():
            done.set_result(time.perf_counter())

    async def audio():
        step = 3200 if paced else 32000
        for i in range(0, len(pcm), step):
            if paced:
                await asyncio.sleep(0.1)
            yield PcmChunk(data=pcm[i : i + step], format=FORMAT)
        ended[0] = time.perf_counter()

    await adapter.run_session(SessionConfig(audio_format=FORMAT, language="en"), audio(), emit)
    return (await done) - ended[0]


async def variant(
    name: str, adapter: ParakeetAdapter, clips: list[bytes], paced: bool = False
) -> dict[str, float]:
    await one(adapter, clips[0], paced)
    await one(adapter, clips[1], paced)
    with Clock() as clock:
        lat = [await one(adapter, c, paced) for c in clips]
    lat.sort()
    row = {
        "median": statistics.median(lat),
        "p95": lat[max(0, int(0.95 * len(lat)) - 1)],
        "mhz": clock.mean,
    }
    print(
        f"{name:28} median {row['median']:.3f}s p95 {row['p95']:.3f}s"
        f" busiest-8 {row['mhz']:.0f} MHz",
        flush=True,
    )
    return row


def isolated_detector(guard: str, threads: int) -> float:
    detect = whisper_detector(guard, threads)
    window = np.random.default_rng(1).standard_normal(48_000).astype(np.float32) * 0.05
    detect(window)
    with Clock():
        times = []
        for _ in range(8):
            t0 = time.perf_counter()
            detect(window)
            times.append(time.perf_counter() - t0)
    return statistics.median(times)


class _AlwaysListens:
    def due(self, language: object) -> bool:
        return True

    def heard(self, language: object, inside: bool) -> None:
        return None


class _NeverListens:
    def due(self, language: object) -> bool:
        return False

    def heard(self, language: object, inside: bool) -> None:
        return None


async def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("--model", required=True)
    ap.add_argument("--guard", required=True)
    ap.add_argument("--manifest", type=Path, required=True)
    ap.add_argument("--category", default="en_us")
    ap.add_argument("--clips", type=int, default=24)
    ap.add_argument("--out", type=Path)
    ap.add_argument("--paced", action="store_true", help="speak the clips in real time")
    args = ap.parse_args()

    clips = load_clips(args.manifest, args.category, args.clips)
    secs = statistics.mean(len(c) / 32000 for c in clips)
    print(
        f"cpus {os.cpu_count()} affinity {len(os.sched_getaffinity(0))} clips {len(clips)} "
        f"mean {secs:.1f}s; idle busiest-8 clock "
        f"{statistics.mean(sorted(mhz(), reverse=True)[:8]):.0f} MHz",
        flush=True,
    )
    result: dict[str, object] = {}
    if args.paced:
        paced_runs = [
            ("guard off", lambda: ParakeetAdapter(args.model)),
            (
                "guard on, shipped",
                lambda: ParakeetAdapter(args.model, language_guard_model=args.guard),
            ),
            ("guard off (again)", lambda: ParakeetAdapter(args.model)),
            (
                "guard on (again)",
                lambda: ParakeetAdapter(args.model, language_guard_model=args.guard),
            ),
        ]
        for threads in (1, 2, 3):
            paced_runs.append(
                (
                    f"guard on, {threads} threads",
                    lambda n=threads: ParakeetAdapter(
                        args.model, language_detector=whisper_detector(args.guard, n)
                    ),
                )
            )
        for name, make in paced_runs:
            result[name] = await variant(name, make(), clips, paced=True)
        if args.out:
            args.out.write_text(json.dumps(result, indent=1))
        return
    for threads in (1, 2, 4, 8):
        took = isolated_detector(args.guard, threads)
        result[f"detector alone, {threads} threads"] = took
        print(f"detector alone, {threads} threads: {took:.3f}s per 3 s window", flush=True)
    runs = [
        ("guard off", ParakeetAdapter(args.model)),
        ("guard on, shipped", ParakeetAdapter(args.model, language_guard_model=args.guard)),
        ("instant detector", ParakeetAdapter(args.model, language_detector=lambda w: ("en", 0.99))),
        ("guard off (again)", ParakeetAdapter(args.model)),
    ]
    for threads in (1, 2, 3, 8):
        detector = whisper_detector(args.guard, threads)
        runs.append(
            (
                f"guard on, {threads} threads",
                ParakeetAdapter(args.model, language_detector=detector),
            )
        )
    for name, adapter in runs:
        result[name] = await variant(name, adapter, clips)
    unsure = language_guard.UNSURE_BELOW
    schedules = (
        ("listened, burst detector (shipped)", None, _AlwaysListens),
        ("listened, 1 thread", 1, _AlwaysListens),
        ("after the decode, 4 threads", None, _NeverListens),
        ("after the decode, 1 thread", 1, _NeverListens),
        ("guard off", None, None),
    )
    for _ in range(2):
        for name, threads, schedule in schedules:
            language_guard.UNSURE_BELOW = 2.0
            if schedule is None:
                adapter = ParakeetAdapter(args.model)
            elif threads is None:
                adapter = ParakeetAdapter(args.model, language_guard_model=args.guard)
            else:
                adapter = ParakeetAdapter(
                    args.model, language_detector=whisper_detector(args.guard, threads)
                )
            if schedule is not None:
                adapter._rest = schedule()
            result[f"{name} #{len(result)}"] = await variant(name, adapter, clips)
    language_guard.UNSURE_BELOW = unsure
    if args.out:
        args.out.write_text(json.dumps(result, indent=1))


asyncio.run(main())
