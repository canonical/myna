#!/usr/bin/env python3
"""A float16 copy of the Parakeet encoder fixed to one number of frames
(fix_encoder_shape.py's output), inputs and outputs kept float32.

    [FP16_KEEP_FP32=Softmax,LayerNormalization,...] fp16_encoder.py FIXED_DIR OUT_DIR
"""

from __future__ import annotations

import os
import sys

import onnx
from onnx import TensorProto, helper
from onnxconverter_common import float16

F32, F16 = TensorProto.FLOAT, TensorProto.FLOAT16
SKIP_OUT = {"Shape", "Range", "Less", "Equal", "Not", "Greater", "ConstantOfShape"}


def _is_index_input(op: str, k: int) -> bool:
    """An input that is a shape, index or condition, not data to cast."""
    shaped = {"Reshape", "Expand", "Tile", "Gather", "Slice", "Unsqueeze", "Squeeze"}
    return (op in shaped and k > 0) or (op == "Where" and k == 0)


def _meet(g: onnx.GraphProto, blocked: set[str]) -> None:
    """Make every node's float inputs agree with the side of the graph it is
    on (fp16 in the layers, fp32 in the front and the mask arithmetic) with a
    Cast where two sides meet, and the graph outputs float32."""
    dtype: dict[str, int] = {}
    for i in g.initializer:
        dtype[i.name] = i.data_type
    for i in g.input:
        dtype[i.name] = i.type.tensor_type.elem_type
    nodes = list(g.node)
    new: list[onnx.NodeProto] = []
    casts: dict[tuple[str, int], str] = {}

    def to(name: str, want: int) -> str:
        if (name, want) not in casts:
            out = f"{name}_as{want}"
            new.append(helper.make_node("Cast", [name], [out], to=want, name=out))
            casts[(name, want)] = out
            dtype[out] = want
        return casts[(name, want)]

    for n in nodes:
        if n.op_type == "Cast":
            new.append(n)
            dtype[n.output[0]] = next(a.i for a in n.attribute if a.name == "to")
            continue
        want = F32 if n.name in blocked else F16
        if n.op_type in {"Shape", "Range", "ConstantOfShape"} or n.op_type == "Constant":
            want = F32
        for k, name in enumerate(n.input):
            if dtype.get(name) in (F32, F16) and dtype[name] != want:
                if _is_index_input(n.op_type, k):
                    continue
                n.input[k] = to(name, want)
        new.append(n)
        for o in n.output:
            if n.op_type in SKIP_OUT:
                continue
            if n.op_type == "Constant":
                v = next((a.t.data_type for a in n.attribute if a.name == "value"), 0)
                dtype[o] = v
            else:
                dtype[o] = (
                    want if any(dtype.get(i) in (F32, F16) for i in n.input) else dtype.get(o, 0)
                )
    for o in g.output:
        if o.type.tensor_type.elem_type == F16:
            o.type.tensor_type.elem_type = F32
        if dtype.get(o.name) == F16:
            fixed = o.name + "_f32"
            for n in new:
                for k, name in enumerate(n.output):
                    if name == o.name:
                        n.output[k] = fixed
            new.append(helper.make_node("Cast", [fixed], [o.name], to=F32, name=fixed))
    del g.node[:]
    g.node.extend(new)


KEEP: set[str] = set(os.environ.get("FP16_KEEP_FP32", "").split(","))  # op types kept in fp32


def main(src_dir: str, out_dir: str) -> None:
    m = onnx.load(os.path.join(src_dir, "encoder-model.onnx"))
    # The conformer layers go to fp16; the convolution front and the mask
    # arithmetic stay fp32 (a converted Mul beside a Cast it cannot see fails).
    front = [
        n.name
        for n in m.graph.node
        if ("layers." not in n.name and "pre_encode/out" not in n.name) or n.op_type in KEEP
    ]
    m16 = float16.convert_float_to_float16(
        m, keep_io_types=True, disable_shape_infer=True, node_block_list=front
    )
    _meet(m16.graph, set(front))
    os.makedirs(out_dir, exist_ok=True)
    onnx.save(
        m16,
        os.path.join(out_dir, "encoder-model.onnx"),
        save_as_external_data=True,
        all_tensors_to_one_file=True,
        location="encoder-model.onnx.data",
    )


main(sys.argv[1], sys.argv[2])
