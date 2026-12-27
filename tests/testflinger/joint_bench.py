#!/usr/bin/env python3
"""Parakeet's decoder_joint per call: on the CPU, on CUDA as the engine runs it
now, and on CUDA with device buffers and a CUDA graph (cuda-graphs-small-
launches). Prints microseconds per call, median of the runs."""

from __future__ import annotations

import argparse
import statistics
import sys
import time

import numpy as np
import onnxruntime as ort


def sess(path: str, kind: str) -> ort.InferenceSession:
    o = ort.SessionOptions()
    o.log_severity_level = 3
    o.intra_op_num_threads = 1
    o.inter_op_num_threads = 1
    if kind == "cpu":
        return ort.InferenceSession(path, o, providers=["CPUExecutionProvider"])
    prov = {"cudnn_conv_algo_search": "HEURISTIC"}
    if kind == "graph":
        prov["enable_cuda_graph"] = "1"
    return ort.InferenceSession(
        path, o, providers=[("CUDAExecutionProvider", prov), "CPUExecutionProvider"]
    )


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("--joint", required=True)
    ap.add_argument("--calls", type=int, default=2000)
    ap.add_argument("--kinds", default="cpu,cuda,graph")
    args = ap.parse_args()
    rng = np.random.default_rng(0)
    enc = rng.standard_normal((1, 1024, 1), dtype=np.float32)
    tgt = np.array([[5]], dtype=np.int32)
    tl = np.array([1], dtype=np.int32)
    s1 = rng.standard_normal((2, 1, 640), dtype=np.float32) * 0.1
    s2 = rng.standard_normal((2, 1, 640), dtype=np.float32) * 0.1
    feeds = {
        "encoder_outputs": enc,
        "targets": tgt,
        "target_length": tl,
        "input_states_1": s1,
        "input_states_2": s2,
    }
    outs = ["outputs", "output_states_1", "output_states_2"]
    ref = None
    for kind in args.kinds.split(","):
        s = sess(args.joint, kind)
        times = []
        if kind in ("cpu", "cuda"):
            for i in range(args.calls + 20):
                t = time.perf_counter()
                logits, _s1, _s2 = s.run(outs, feeds)
                if i >= 20:
                    times.append((time.perf_counter() - t) * 1e6)
        else:
            dev = {k: ort.OrtValue.ortvalue_from_numpy(v, "cuda", 0) for k, v in feeds.items()}
            io = s.io_binding()
            for k, v in dev.items():
                io.bind_ortvalue_input(k, v)
            for o in outs:
                io.bind_output(o, "cuda", 0)
            for i in range(args.calls + 20):
                t = time.perf_counter()
                for k, v in feeds.items():
                    dev[k].update_inplace(v)
                s.run_with_iobinding(io)
                o = io.get_outputs()
                logits = o[0].numpy()
                if i >= 20:
                    times.append((time.perf_counter() - t) * 1e6)
        logits = np.asarray(logits).reshape(-1)
        if ref is None:
            ref = logits
        p95 = sorted(times)[int(len(times) * 0.95)]
        diff = np.abs(logits - ref).max()
        sys.stdout.write(
            f"{kind:6} median {statistics.median(times):7.0f} us  p95 {p95:7.0f}"
            f"  maxdiff vs first {diff:.2e}\n"
        )
        sys.stdout.flush()
        del s


main()
