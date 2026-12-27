#!/usr/bin/env python3
"""Parakeet's NVIDIA engine over FLEURS clips, batch and streaming, for the
region profiler and ORT's trace of the encoder (latency.sh, .kb/profiling.md).

Run with MYNA_PROFILE_DIR and MYNA_ORT_PROFILE set; ORT writes the trace when
the process exits.
"""

from __future__ import annotations

import argparse
import asyncio
import json
import statistics
import sys
import time
import wave
from pathlib import Path

from myna.core import AudioFormat, PcmChunk, SessionConfig
from myna.core.events import TranscriptionDone
from myna.testbed import parakeet
from myna.testbed.parakeet import ParakeetAdapter

FORMAT = AudioFormat(sample_rate_hz=16_000, channels=1, sample_width_bytes=2)


def load_clips(manifest: Path, category: str, limit: int) -> list[bytes]:
    clips = [c for c in json.loads(manifest.read_text())["clips"] if c["category"] == category]
    out = []
    for clip in clips[:limit]:
        with wave.open(str(manifest.parent / clip["path"])) as w:
            out.append(w.readframes(w.getnframes()))
    return out


async def one(adapter: ParakeetAdapter, pcm: bytes, realtime: bool) -> tuple[float, str]:
    done: asyncio.Future[float] = asyncio.get_running_loop().create_future()
    ended = [0.0]
    text: list[str] = []

    async def emit(event: object) -> None:
        if isinstance(event, TranscriptionDone) and not done.done():
            text.append(event.text)
            done.set_result(time.perf_counter())

    async def audio():
        step = 3200 if realtime else 32000
        for i in range(0, len(pcm), step):
            yield PcmChunk(data=pcm[i : i + step], format=FORMAT)
            if realtime:
                await asyncio.sleep(step / 32000)
        ended[0] = time.perf_counter()

    await adapter.run_session(SessionConfig(audio_format=FORMAT, language="en"), audio(), emit)
    return (await done) - ended[0], text[0] if text else ""


async def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("--model", required=True)
    ap.add_argument("--device", default="cuda")
    ap.add_argument("--manifest", type=Path, required=True)
    ap.add_argument("--category", default="en_us")
    ap.add_argument("--clips", type=int, default=8)
    ap.add_argument("--modes", default="batch,streaming")
    ap.add_argument("--bucket", type=int, help="CUDA_BUCKET_FRAMES (1 = no padding)")
    ap.add_argument("--texts", type=Path, help="write the transcripts here as JSON")
    ap.add_argument(
        "--passes", type=int, default=1, help="run the clips this often, report the last"
    )
    ap.add_argument("--latencies", type=Path, help="write every clip's final latency here as JSON")
    args = ap.parse_args()
    if args.bucket:
        parakeet.CUDA_BUCKET_FRAMES = args.bucket
    clips = load_clips(args.manifest, args.category, args.clips)
    texts: dict[str, list[str]] = {}
    latencies: dict[str, list[float]] = {}
    for mode in args.modes.split(","):
        adapter = ParakeetAdapter(args.model, device=args.device, streaming=mode == "streaming")
        realtime = mode == "streaming"
        await one(adapter, clips[0], False)
        for _ in range(args.passes):
            got = [await one(adapter, c, realtime) for c in clips[1:]]
        texts[mode] = [t for _, t in got]
        latencies[mode] = [t for t, _ in got]
        lat = sorted(latencies[mode])
        model = adapter._model
        ran = (
            "?"
            if model is None
            else f"{model.device}{' (gpu unavailable)' if model.gpu_unavailable else ''}"
        )
        out = (
            f"{mode:10} {args.device}, ran on {ran}: {len(lat)} clips, final latency median "
            f"{statistics.median(lat):.3f}s mean {statistics.mean(lat):.3f}s "
            f"p90 {lat[int(0.9 * len(lat))]:.3f}s max {lat[-1]:.3f}s\n"
        )
        sys.stdout.write(out)
    if args.latencies:
        args.latencies.write_text(json.dumps(latencies))
    if args.texts:
        args.texts.write_text(json.dumps(texts))


asyncio.run(main())
