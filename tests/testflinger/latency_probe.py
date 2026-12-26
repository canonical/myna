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
import multiprocessing
import os
import statistics
import threading
import time
import wave
from pathlib import Path

import numpy as np

from myna.core import AudioFormat, PcmChunk, SessionConfig
from myna.core.events import TranscriptionDone
from myna.testbed.language_guard import whisper_detector
from myna.testbed.parakeet import ParakeetAdapter

FORMAT = AudioFormat(sample_rate_hz=16_000, channels=1, sample_width_bytes=2)


def mhz() -> list[float]:
    out = []
    for line in Path("/proc/cpuinfo").read_text().splitlines():
        if line.startswith("cpu MHz"):
            out.append(float(line.split(":")[1]))
    return out


def powercap() -> list[tuple[str, Path]]:
    root = Path("/sys/class/powercap")
    if not root.is_dir():
        return []
    return [
        (d.read_text().strip() if (d := p / "name").exists() else p.name, p)
        for p in sorted(root.iterdir())
        if (p / "energy_uj").exists()
    ]


def describe_power() -> str:
    lines = []
    for name, p in powercap():
        limits = [
            f"{(p / f'constraint_{i}_name').read_text().strip()} "
            f"{int((p / f'constraint_{i}_power_limit_uw').read_text()) / 1e6:.0f} W"
            for i in range(3)
            if (p / f"constraint_{i}_power_limit_uw").exists()
        ]
        lines.append(f"{name}: {', '.join(limits)}")
    hwmon = [(h / "name").read_text().strip() for h in Path("/sys/class/hwmon").glob("hwmon*")]
    return "; ".join(lines or ["no powercap"]) + f" | hwmon {sorted(set(hwmon))}"


def package_joules() -> float | None:
    zones = [p for name, p in powercap() if name.startswith("package")]
    if not zones:
        return None
    try:
        return sum(int((p / "energy_uj").read_text()) for p in zones) / 1e6
    except OSError:
        return None


def _serve(conn: object, guard: str, threads: int) -> None:
    detect = whisper_detector(guard, threads)
    conn.send("ready")  # type: ignore[attr-defined]
    while True:
        conn.send(detect(conn.recv()))  # type: ignore[attr-defined]


def process_detector(guard: str, threads: int):  # type: ignore[no-untyped-def]
    """The detector in a process of its own: no allocator or page tables shared."""
    ctx = multiprocessing.get_context("spawn")
    parent, child = ctx.Pipe()
    ctx.Process(target=_serve, args=(child, guard, threads), daemon=True).start()
    parent.recv()
    lock = threading.Lock()

    def detect(window):  # type: ignore[no-untyped-def]
        with lock:
            parent.send(window)
            return parent.recv()

    return detect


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


async def one(adapter: ParakeetAdapter, pcm: bytes) -> float:
    done: asyncio.Future[float] = asyncio.get_running_loop().create_future()
    ended = [0.0]

    async def emit(event: object) -> None:
        if isinstance(event, TranscriptionDone) and not done.done():
            done.set_result(time.perf_counter())

    async def audio():
        for i in range(0, len(pcm), 32000):
            yield PcmChunk(data=pcm[i : i + 32000], format=FORMAT)
        ended[0] = time.perf_counter()

    await adapter.run_session(SessionConfig(audio_format=FORMAT, language="en"), audio(), emit)
    return (await done) - ended[0]


async def variant(name: str, adapter: ParakeetAdapter, clips: list[bytes]) -> dict[str, float]:
    await one(adapter, clips[0])
    await one(adapter, clips[1])
    j0, t0 = package_joules(), time.perf_counter()
    with Clock() as clock:
        lat = [await one(adapter, c) for c in clips]
    j1 = package_joules()
    watts = (j1 - j0) / (time.perf_counter() - t0) if j0 is not None and j1 is not None else 0.0
    lat.sort()
    row = {
        "median": statistics.median(lat),
        "p95": lat[max(0, int(0.95 * len(lat)) - 1)],
        "mhz": clock.mean,
        "watts": watts,
    }
    print(
        f"{name:28} median {row['median']:.3f}s p95 {row['p95']:.3f}s"
        f" busiest-8 {row['mhz']:.0f} MHz pkg {row['watts']:.1f} W",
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


async def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("--model", required=True)
    ap.add_argument("--guard", required=True)
    ap.add_argument("--manifest", type=Path, required=True)
    ap.add_argument("--category", default="en_us")
    ap.add_argument("--clips", type=int, default=24)
    ap.add_argument("--out", type=Path)
    args = ap.parse_args()

    clips = load_clips(args.manifest, args.category, args.clips)
    secs = statistics.mean(len(c) / 32000 for c in clips)
    print(
        f"cpus {os.cpu_count()} affinity {len(os.sched_getaffinity(0))} clips {len(clips)} "
        f"mean {secs:.1f}s; idle busiest-8 clock "
        f"{statistics.mean(sorted(mhz(), reverse=True)[:8]):.0f} MHz",
        flush=True,
    )
    print(f"power: {describe_power()}", flush=True)
    result: dict[str, object] = {}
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
    detectors = [
        ("detector, no arena", whisper_detector(args.guard, 4, arena=False)),
        ("detector in its own process", process_detector(args.guard, 4)),
        ("detector, 4 threads again", whisper_detector(args.guard, 4)),
    ]
    runs += [(n, ParakeetAdapter(args.model, language_detector=d)) for n, d in detectors]
    runs.append(("guard off (third)", ParakeetAdapter(args.model)))
    for name, adapter in runs:
        result[name] = await variant(name, adapter, clips)
    if args.out:
        args.out.write_text(json.dumps(result, indent=1))


if __name__ == "__main__":
    asyncio.run(main())
