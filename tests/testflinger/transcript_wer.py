#!/usr/bin/env python3
"""Parakeet's NVIDIA engine over every clip of some manifests, batch and
streaming: WER against the references and the transcripts, to compare two
model dirs (cuda-graphs-small-launches: fp32 against an fp16 encoder)."""

from __future__ import annotations

import argparse
import asyncio
import json
import re
import sys
import wave
from pathlib import Path

from myna.core import AudioFormat, PcmChunk, SessionConfig
from myna.core.events import TranscriptionDone
from myna.testbed.parakeet import ParakeetAdapter

FORMAT = AudioFormat(sample_rate_hz=16_000, channels=1, sample_width_bytes=2)


def words(text: str) -> list[str]:
    return re.sub(r"[^a-z0-9' ]", " ", text.lower().replace("-", " ")).split()


def edits(ref: list[str], hyp: list[str]) -> int:
    row = list(range(len(hyp) + 1))
    for i, r in enumerate(ref, 1):
        prev, row[0] = row[0], i
        for j, h in enumerate(hyp, 1):
            prev, row[j] = row[j], min(row[j] + 1, row[j - 1] + 1, prev + (r != h))
    return row[-1]


async def decode(adapter: ParakeetAdapter, pcm: bytes, realtime: bool) -> str:
    text: list[str] = []

    async def emit(event: object) -> None:
        if isinstance(event, TranscriptionDone):
            text.append(event.text)

    async def audio():
        step = 3200 if realtime else 64000
        for i in range(0, len(pcm), step):
            yield PcmChunk(data=pcm[i : i + step], format=FORMAT)
            if realtime:
                await asyncio.sleep(step / 32000 / 4)

    await adapter.run_session(SessionConfig(audio_format=FORMAT, language="en"), audio(), emit)
    return text[-1] if text else ""


async def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("--model", required=True)
    ap.add_argument("--manifest", type=Path, action="append", required=True)
    ap.add_argument("--modes", default="batch,streaming")
    ap.add_argument("--device", default="cuda", choices=["cuda", "cpu"])
    ap.add_argument("--out", type=Path, required=True)
    args = ap.parse_args()
    clips = []
    for m in args.manifest:
        for c in json.loads(m.read_text())["clips"]:
            with wave.open(str(m.parent / c["path"])) as w:
                clips.append((c["id"], c["text"], w.readframes(w.getnframes())))
    # Everything end to end as one recording: a model that is fine on a clip
    # can still drift over minutes (an fp16 encoder once did).
    clips.append(("concat", " ".join(c[1] for c in clips), b"".join(c[2] for c in clips)))
    result: dict[str, dict] = {}
    for mode in args.modes.split(","):
        adapter = ParakeetAdapter(args.model, device=args.device, streaming=mode == "streaming")
        await decode(adapter, clips[0][2], False)
        hyps = {cid: await decode(adapter, pcm, mode == "streaming") for cid, _, pcm in clips}
        singles = clips[:-1]
        err = sum(edits(words(ref), words(hyps[cid])) for cid, ref, _ in singles)
        n = sum(len(words(ref)) for _, ref, _ in singles)
        cid, ref, pcm = clips[-1]
        long_err = edits(words(ref), words(hyps[cid]))
        pct = 100 * long_err / len(words(ref))
        sys.stdout.write(f"{mode:10} the {len(pcm) / 32000:.0f} s concatenation WER {pct:.2f}%\n")
        result[mode] = {"wer": err / n, "errors": err, "words": n, "texts": hyps}
        sys.stdout.write(
            f"{mode:10} WER {100 * err / n:.2f}% ({err}/{n}) over {len(singles)} clips\n"
        )
    args.out.write_text(json.dumps(result, indent=1))


asyncio.run(main())
