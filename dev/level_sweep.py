#!/usr/bin/env python3
"""WER against input level, per backend: the same clips scaled to each level.

A user with a quiet microphone or a low input gain sends the backends the
same speech at a lower level. This scales the perf gate's short FLEURS clips
to each target RMS (dBFS over the whole clip, clipped to 16 bit), sweeps every
backend over them with ``myna-bench bench`` and prints the mean WER and the
number of clips that came back empty, per level.

    uv run --project server --isolated --no-dev --extra parakeet --extra whisper \\
        --extra benchmarker python dev/level_sweep.py --whisper-model DIR \\
        --nemotron-model DIR --out results/levels

Clips are sent flat out (the decoders see the same windows, not at the same
pace). Pass ``--realtime`` for the pace of a microphone.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import math
import sys
import wave
from pathlib import Path

import numpy as np

import perf_gate

LEVELS = (-20, -26, -32, -38, -44, -50, -56, -62, -66)


def scaled(src: Path, dst: Path, level_db: float) -> None:
    """``src`` as 16 bit mono with its RMS at ``level_db`` dBFS."""
    with wave.open(str(src)) as w:
        rate = w.getframerate()
        pcm = np.frombuffer(w.readframes(w.getnframes()), dtype=np.int16).astype(np.float64)
    rms = math.sqrt(float((pcm * pcm).mean())) / 32768.0
    gain = 10 ** (level_db / 20) / rms
    out = np.clip(np.round(pcm * gain), -32768, 32767).astype(np.int16)
    with wave.open(str(dst), "wb") as w:
        w.setnchannels(1)
        w.setsampwidth(2)
        w.setframerate(rate)
        w.writeframes(out.tobytes())


def manifest_at(base: Path, out: Path, level_db: int, clips: int) -> Path:
    data = json.loads((base / "short.json").read_text())
    data.pop("corpus_id", None)
    chosen = []
    for clip in data["clips"][:clips]:
        dst = out / f"{level_db}" / Path(clip["path"]).name
        dst.parent.mkdir(parents=True, exist_ok=True)
        scaled(base / clip["path"], dst, level_db)
        digest = hashlib.sha256(dst.read_bytes()).hexdigest()
        chosen.append(dict(clip, path=str(dst), sha256=digest))
    data["clips"] = chosen
    path = out / f"manifest{level_db}.json"
    path.write_text(json.dumps(data))
    return path


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("--base", type=Path, default=perf_gate.CACHE / "perf-gate/corpus-20-300")
    ap.add_argument("--clips", type=int, default=10)
    ap.add_argument("--levels", default=",".join(map(str, LEVELS)))
    ap.add_argument("--engines", default="parakeet,whisper-batch,whisper-streaming,nemotron")
    ap.add_argument("--parakeet-model", type=Path)
    ap.add_argument("--whisper-model", type=Path)
    ap.add_argument("--nemotron-model", type=Path)
    ap.add_argument("--tree", type=Path, default=perf_gate.REPO)
    ap.add_argument("--realtime", action="store_true")
    ap.add_argument("--out", type=Path, required=True)
    args = ap.parse_args(argv)

    parakeet = args.parakeet_model or perf_gate.CACHE / "models/parakeet-tdt-0.6b-v3-int8"
    engines = {
        "parakeet": ("parakeet", parakeet, True, ()),
        "whisper-batch": ("whisper", args.whisper_model, False, ("--compute-type", "int8")),
        "whisper-streaming": ("whisper", args.whisper_model, True, ("--compute-type", "int8")),
        "nemotron": ("nemotron", args.nemotron_model, True, ()),
    }
    levels = [int(x) for x in args.levels.split(",")]
    args.out.mkdir(parents=True, exist_ok=True)
    manifests = {lv: manifest_at(args.base, args.out, lv, args.clips) for lv in levels}
    table: dict[str, dict[int, tuple[float, int]]] = {}
    for name in args.engines.split(","):
        adapter, model, streaming, extra = engines[name]
        if model is None:
            ap.error(f"--{adapter}-model is required for {name}")
        server = perf_gate.Server(
            args.tree.resolve(),
            sys.executable,
            model,
            Path("none"),
            streaming=streaming,
            adapter=adapter,
            extra=extra,
        )
        table[name] = {}
        try:
            flags = ["--streaming"] if streaming else []
            if args.realtime:
                flags.append("--realtime")
            for lv in levels:
                rows = perf_gate.bench(
                    sys.executable,
                    args.tree.resolve() / "server/src",
                    server.socket,
                    manifests[lv],
                    server.dir / f"{lv}.jsonl",
                    f"level/{name}/{lv}",
                    *flags,
                )
                wers = [r["wer"] for r in rows]
                empty = sum(1 for w in wers if w >= 0.999)
                table[name][lv] = (sum(wers) / len(wers), empty)
                print(
                    f"{name} {lv} dBFS: WER {table[name][lv][0]:.3f}, empty {empty}/{len(rows)}",
                    flush=True,
                )
        finally:
            server.stop()
        (args.out / "levels.json").write_text(json.dumps(table, indent=1))
    names = list(table)
    print("\n| level dBFS | " + " | ".join(names) + " |")
    print("|---|" + "---|" * len(names))
    for lv in levels:
        cells = [
            f"{table[n][lv][0]:.3f} ({table[n][lv][1]} empty)" if lv in table[n] else "-"
            for n in names
        ]
        print(f"| {lv} | " + " | ".join(cells) + " |")
    return 0


if __name__ == "__main__":
    sys.exit(main())
