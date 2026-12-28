#!/usr/bin/env python3
"""A soak: dictate through the built daemon and one backend for hours and see what grows.

Every ``--period`` seconds a recorded clip is played into a virtual microphone and
dictated into a focused field, exactly as the perf gate's dictation journeys do
(dev/perf_session.py, under dev/gated-tests.sh's private desktop services). Every
minute the daemon, the backend and each service of the private session are sampled
for memory, descriptors, threads and sockets (dev/soak_sample.py). At the end
dev/soak_report.py judges the drift after the warm-up.

    flock -s ~/perf-gate.lock uv run --project server --isolated --no-dev \\
        --extra parakeet --extra benchmarker python dev/soak.py --engine parakeet --hours 4

The whisper backend wants ``--extra whisper`` and ``--model`` a CTranslate2 model dir;
the nemotron backend wants ``--extra nemotron`` and ``--model`` its ONNX model dir.
"""

from __future__ import annotations

import argparse
import contextlib
import json
import os
import shutil
import signal
import subprocess
import sys
import wave
from pathlib import Path

import numpy as np

import perf_gate
import soak_report

HERE = Path(__file__).resolve().parent
MAX_CLIP_S = 11.0
MIN_P90_RMS = 0.006


def loud_enough(path: Path) -> bool:
    """Whether the clip's speech sits above the streaming decoders' speech floor
    (-48 dBFS): some FLEURS recordings are quieter than a microphone ever is, and
    Whisper's streaming path rightly hears nothing in them."""
    with wave.open(str(path)) as w:
        pcm = np.frombuffer(w.readframes(w.getnframes()), dtype=np.int16).astype(np.float32)
    frames = len(pcm) // 480
    block = pcm[: frames * 480].reshape(-1, 480) / 32768.0
    return float(np.percentile(np.sqrt((block * block).mean(axis=1)), 90)) >= MIN_P90_RMS


def clips(manifest: Path) -> list[Path]:
    """The corpus's short clips that fit between two ticks and are loud enough."""
    data = json.loads(manifest.read_text())
    found = []
    for clip in data["clips"]:
        path = manifest.parent / clip["path"]
        with wave.open(str(path)) as w:
            fits = w.getnframes() / w.getframerate() <= MAX_CLIP_S
        if fits and loud_enough(path):
            found.append(path)
    return sorted(found)


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("--engine", choices=("parakeet", "whisper", "nemotron"), default="parakeet")
    ap.add_argument("--hours", type=float, default=4.0)
    ap.add_argument("--period", type=float, default=20.0)
    ap.add_argument("--sample-every", type=float, default=60.0)
    ap.add_argument("--model", type=Path)
    ap.add_argument(
        "--server-arg",
        action="append",
        default=[],
        help="an extra flag for the server, repeatable",
    )
    ap.add_argument("--streaming", action=argparse.BooleanOptionalAction, default=True)
    ap.add_argument("--tree", type=Path, default=perf_gate.REPO)
    ap.add_argument("--python", default=sys.executable)
    ap.add_argument(
        "--manifest",
        type=Path,
        default=perf_gate.CACHE / "perf-gate/corpus-20-300/short.json",
        help="the perf gate's short-clip manifest (FLEURS en_us)",
    )
    ap.add_argument("--bin-dir", type=Path)
    ap.add_argument("--out", type=Path, required=True)
    ap.add_argument("--warmup", type=float, default=1800.0)
    ap.add_argument("--window", type=float, default=1800.0)
    args = ap.parse_args(argv)

    default_model = {
        "parakeet": perf_gate.CACHE / "models/parakeet-tdt-0.6b-v3-int8",
        "whisper": None,
        "nemotron": None,
    }[args.engine]
    model = args.model or default_model
    if model is None:
        ap.error(f"--model is required for {args.engine}")
    tree = args.tree.resolve()
    found = clips(args.manifest)
    if not found:
        raise SystemExit(f"soak: no clip under {MAX_CLIP_S:.0f} s in {args.manifest}")
    bins = perf_gate.binaries(tree, args.bin_dir)
    args.out.mkdir(parents=True, exist_ok=True)
    guard = perf_gate.CACHE / "models/whisper-base-lid-onnx"
    server = perf_gate.Server(
        tree,
        args.python,
        model,
        guard if guard.exists() else Path("none"),
        streaming=args.streaming,
        adapter=args.engine,
        extra=tuple(args.server_arg),
    )
    print(
        f"soak: {args.engine} server pid {server.proc.pid}, {len(found)} clips,"
        f" {args.hours} h, out {args.out}",
        flush=True,
    )
    cmd = [
        str(HERE / "gated-tests.sh"),
        sys.executable,
        str(HERE / "perf_session.py"),
        "--daemon",
        str(bins / "myna-desktop"),
        "--provider-dir",
        str(server.dir),
        "--server-pid",
        str(server.proc.pid),
        "--clip",
        str(found[0]),
        "--real-runtime",
        os.environ.get("XDG_RUNTIME_DIR", f"/run/user/{os.getuid()}"),
        "--soak-seconds",
        str(args.hours * 3600),
        "--period",
        str(args.period),
        "--sample-every",
        str(args.sample_every),
        "--out",
        str(args.out),
        "--keep",
        str(args.out / "daemon"),
    ]
    for clip in found:
        cmd += ["--soak-clip", str(clip)]
    with (
        (args.out / "session.out").open("w") as o,
        (args.out / "session.err").open("w") as e,
    ):
        proc = subprocess.Popen(  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
            cmd,
            env={**os.environ, "PYTHONPATH": str(HERE)},
            stdout=o,
            stderr=e,
            start_new_session=True,
        )
        (args.out / "pids").write_text(f"server {server.proc.pid}\nsession {proc.pid}\n")
        try:
            code = proc.wait(args.hours * 3600 + 900)
        except subprocess.TimeoutExpired:
            code = None
        finally:
            with contextlib.suppress(ProcessLookupError):
                os.killpg(proc.pid, signal.SIGTERM)
            shutil.copyfile(server.dir / "server.log", args.out / "server.log")
            server.stop()
    print(f"soak: the session driver ended with {code}", flush=True)
    samples = args.out / "samples.jsonl"
    if not samples.exists():
        return 1
    report = soak_report.main(
        [
            str(samples),
            "--warmup",
            str(args.warmup),
            "--window",
            str(args.window),
            "--sessions",
            str(args.out / "sessions.jsonl"),
        ]
    )
    return report if code == 0 else 1


if __name__ == "__main__":
    sys.exit(main())
