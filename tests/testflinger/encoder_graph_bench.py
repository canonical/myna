#!/usr/bin/env python3
"""Parakeet's CUDA encoder and joint per run, with and without CUDA graphs or
fp16, on real features (cuda-graphs-small-launches).

Interleaves the variants run by run so a shared card hits each alike.
"""

from __future__ import annotations

import argparse
import json
import statistics
import sys
import time
import wave
from pathlib import Path

import numpy as np
import onnxruntime as ort

from myna.testbed.parakeet import bucketed_features, model_files


def features_of(model_dir: Path, wav: Path) -> np.ndarray:
    with wave.open(str(wav)) as w:
        pcm = np.frombuffer(w.readframes(w.getnframes()), dtype=np.int16).astype(np.float32) / 32768
    pre = ort.InferenceSession(str(model_dir / "nemo128.onnx"), providers=["CPUExecutionProvider"])
    feats, _ = pre.run(
        ["features", "features_lens"],
        {"waveforms": pcm.reshape(1, -1), "waveforms_lens": np.array([len(pcm)], dtype=np.int64)},
    )
    return feats


def session(path: str, graph: bool) -> ort.InferenceSession:
    opts = ort.SessionOptions()
    opts.log_severity_level = 3
    opts.intra_op_num_threads = 3
    opts.inter_op_num_threads = 1
    prov = {"cudnn_conv_algo_search": "HEURISTIC"}
    if graph:
        prov["enable_cuda_graph"] = "1"
    return ort.InferenceSession(
        path, opts, providers=[("CUDAExecutionProvider", prov), "CPUExecutionProvider"]
    )


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("--model", type=Path, required=True)
    ap.add_argument("--wav", type=Path, required=True)
    ap.add_argument("--seconds", default="2,5,10,15")
    ap.add_argument("--runs", type=int, default=30)
    ap.add_argument("--variants", default="base,fixed,graph")
    ap.add_argument(
        "--fixed-dir", type=Path, required=True, help="fixed<frames>/ models (fix_encoder_shape.py)"
    )
    ap.add_argument("--fp16-dir", type=Path, help="the same, float16 (fp16_encoder.py)")
    ap.add_argument("--json", type=Path)
    ap.add_argument(
        "--save", type=Path, help="keep each variant's output here to compare across runs"
    )
    args = ap.parse_args()
    files = model_files(str(args.model))
    feats = features_of(args.model, args.wav)
    out: dict[str, dict[str, float]] = {}
    sess: dict[str, ort.InferenceSession] = {}
    for sec in (int(s) for s in args.seconds.split(",")):
        frames = sec * 100
        reps = -(-frames // feats.shape[-1])
        x = bucketed_features(np.tile(feats, (1, 1, reps))[..., :frames])
        ln = np.array([frames - 37], dtype=np.int64)
        sess = {}
        for v in args.variants.split(","):
            if v == "base":
                sess[v] = session(files.encoder, False)
            else:
                half = v.startswith("fp16")
                root = (args.fp16_dir if half else args.fixed_dir) / f"fixed{frames}"
                sess[v] = session(str(root / "encoder-model.onnx"), v.endswith("graph"))
        res: dict[str, list[float]] = {v: [] for v in sess}
        ref = None
        for v, s in sess.items():
            if v.endswith("graph"):
                io = s.io_binding()
                xin = ort.OrtValue.ortvalue_from_numpy(x, "cuda", 0)
                lin = ort.OrtValue.ortvalue_from_numpy(ln, "cuda", 0)
                io.bind_ortvalue_input("audio_signal", xin)
                io.bind_ortvalue_input("length", lin)
                io.bind_output("outputs", "cuda", 0)
                io.bind_output("encoded_lengths", "cuda", 0)
                ro = ort.RunOptions()
                ro.add_run_config_entry("gpu_graph_id", "1")
                s._bench = (io, ro)  # type: ignore[attr-defined]
        for i in range(args.runs + 2):
            for v, s in sess.items():
                t = time.perf_counter()
                if v.endswith("graph"):
                    io, ro = s._bench  # type: ignore[attr-defined]
                    s.run_with_iobinding(io, ro)
                    o = io.copy_outputs_to_cpu()
                else:
                    o = s.run(["outputs", "encoded_lengths"], {"audio_signal": x, "length": ln})
                dt = (time.perf_counter() - t) * 1000
                if i >= 2:
                    res[v].append(dt)
                if i == 0 and args.save:
                    args.save.mkdir(parents=True, exist_ok=True)
                    n = int(o[1][0])
                    np.save(args.save / f"{v}-{sec}.npy", o[0][..., :n])
                if i == 0:
                    if ref is None:
                        ref = o[0]
                    res.setdefault(v + "_maxdiff", []).append(float(np.abs(o[0] - ref).max()))
        out[str(sec)] = {v: statistics.median(res[v]) for v in sess}
        for v in sess:
            out[str(sec)][v + "_maxdiff"] = res[v + "_maxdiff"][0]
        del sess
        sys.stdout.write(f"{sec} s {out[str(sec)]}\n")
    if args.json:
        args.json.write_text(json.dumps(out))


main()
