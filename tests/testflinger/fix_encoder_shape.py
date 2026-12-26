#!/usr/bin/env python3
"""A copy of the Parakeet encoder with its input fixed to one number of
frames, for ORT's CUDA graphs (cuda-graphs-small-launches).

With the shape static ORT folds the shape arithmetic away (2,207 nodes become
1,368) and everything left runs on the GPU, which graph capture needs. The one
node the CUDA provider refuses is a Tile of a bool mask; it is wrapped in
casts. The weights are hard-linked, not copied.

    fix_encoder_shape.py MODEL_DIR OUT_DIR FRAMES
"""

from __future__ import annotations

import os
import sys

import onnx
from onnx import TensorProto, helper


def main(model_dir: str, out_dir: str, frames: int) -> None:
    src = os.path.join(model_dir, "encoder-model.onnx")
    m = onnx.load(src, load_external_data=False)
    g = m.graph
    for i in g.input:
        d = i.type.tensor_type.shape.dim
        d[0].dim_value = 1
        if i.name == "audio_signal":
            d[2].dim_value = frames
    for n in list(g.node):
        if n.op_type == "Tile":
            a, o = n.input[0], n.output[0]
            n.input[0], n.output[0] = a + "_f", o + "_f"
            at = list(g.node).index(n)
            g.node.insert(at, helper.make_node("Cast", [a], [a + "_f"], to=TensorProto.FLOAT))
            g.node.insert(at + 2, helper.make_node("Cast", [o + "_f"], [o], to=TensorProto.BOOL))
    os.makedirs(out_dir, exist_ok=True)
    onnx.save(m, os.path.join(out_dir, "encoder-model.onnx"))
    data = os.path.join(out_dir, "encoder-model.onnx.data")
    if not os.path.exists(data):
        os.link(src + ".data", data)


main(sys.argv[1], sys.argv[2], int(sys.argv[3]))
