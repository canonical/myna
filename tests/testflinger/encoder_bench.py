#!/usr/bin/env python3
"""Parakeet's CUDA encoder per run for one model dir, at a few window lengths,
on real features padded to whole-second buckets as the engine does. Run it once
per dir (an fp32 and an fp16 one) inside ``flock ~/perf-gate.lock``:

    encoder_bench.py --model DIR --wav CLIP.wav [--seconds 2,5,10,15] [--runs 30]

Prints the median milliseconds per run for each length, back to back, with the
engine's arena shrinkage, and with an 80 ms gap between runs as a decode leaves
the GPU (milliseconds).
"""

from __future__ import annotations

import argparse
import statistics
import sys
import time
import wave
from pathlib import Path

import numpy as np
import onnxruntime as ort

from myna.testbed.parakeet import (
    CUDA_PROVIDER,
    bucketed_features,
    encoder_run_options,
    model_files,
)


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("--model", type=Path, required=True)
    ap.add_argument("--wav", type=Path, required=True)
    ap.add_argument("--seconds", default="2,5,10,15")
    ap.add_argument("--runs", type=int, default=30)
    args = ap.parse_args()
    with wave.open(str(args.wav)) as w:
        pcm = np.frombuffer(w.readframes(w.getnframes()), dtype=np.int16).astype(np.float32)
    pre = ort.InferenceSession(str(args.model / "nemo128.onnx"), providers=["CPUExecutionProvider"])
    feats, _ = pre.run(
        ["features", "features_lens"],
        {
            "waveforms": (pcm / 32768).reshape(1, -1),
            "waveforms_lens": np.array([len(pcm)], dtype=np.int64),
        },
    )
    opts = ort.SessionOptions()
    opts.log_severity_level = 3
    opts.intra_op_num_threads = 3
    opts.inter_op_num_threads = 1
    files = model_files(str(args.model), "cuda")
    enc = ort.InferenceSession(
        files.encoder, opts, providers=[CUDA_PROVIDER, "CPUExecutionProvider"]
    )
    sys.stdout.write(f"{files.precision} encoder {Path(files.encoder).name}\n")
    for sec in (int(s) for s in args.seconds.split(",")):
        frames = sec * 100
        x = bucketed_features(np.tile(feats, (1, 1, -(-frames // feats.shape[-1])))[..., :frames])
        feed = {"audio_signal": x, "length": np.array([frames - 37], dtype=np.int64)}
        line = f"{sec:3d} s"
        shrink = encoder_run_options(ort, "cuda")
        for label, run_options, gap in (
            ("back-to-back", None, 0.0),
            ("shrink", shrink, 0.0),
            ("gap 80 ms", None, 0.08),
            ("gap 80 ms + shrink", shrink, 0.08),
        ):
            times = []
            for i in range(args.runs + 2):
                time.sleep(gap)
                t = time.perf_counter()
                enc.run(["outputs", "encoded_lengths"], feed, run_options)
                if i >= 2:
                    times.append((time.perf_counter() - t) * 1000)
            line += f"  {label} {statistics.median(times):6.1f}"
        sys.stdout.write(line + "\n")


main()
