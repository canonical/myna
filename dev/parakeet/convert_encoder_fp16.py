#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.12,<3.13"
# dependencies = [
#     "onnx==1.22.0",
#     "onnxconverter-common==1.16.0",
# ]
# ///
"""Make the fp16 encoder the nvidia-gpu engine can serve from the fp32 export.

    dev/parakeet/convert_encoder_fp16.py [--model-dir DIR]

Reads ``encoder-model.onnx`` from the fp32 model dir that
export_parakeet_onnx.py wrote (default: ``parakeet-tdt-0.6b-v3-fp32`` in the
model cache) and writes ``encoder-model.fp16.onnx`` and its ``.data`` beside
it, 1.2 GB against 2.4 GB. ``myna.testbed.parakeet.model_files`` prefers that
file on CUDA; the fp32 joint and the CPU's fp32 encoder are untouched.

Only the conformer layers and the output projection of the subsampling are
converted. The convolution front, the mask arithmetic and the graph inputs and
outputs stay fp32, with a Cast where the two sides meet: converting them as
well leaves a Mul beside a Cast the converter cannot see, and the graph fails
to load. The earlier attempts at fp16 (``onnxruntime.transformers.float16``,
NeMo's autocast) lost accuracy and speed; this one is gated on FLEURS in the
25 languages, clean and in babble (tests/testflinger/fp16_gate.py).
"""

from __future__ import annotations

import argparse
import os
from pathlib import Path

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


def convert(model_dir: Path) -> Path:
    model = onnx.load(str(model_dir / "encoder-model.onnx"))
    front = [
        n.name
        for n in model.graph.node
        if "layers." not in n.name and "pre_encode/out" not in n.name
    ]
    half = float16.convert_float_to_float16(
        model, keep_io_types=True, disable_shape_infer=True, node_block_list=front
    )
    _meet(half.graph, set(front))
    out = model_dir / "encoder-model.fp16.onnx"
    onnx.save(
        half,
        str(out),
        save_as_external_data=True,
        all_tensors_to_one_file=True,
        location=out.name + ".data",
    )
    # onnx creates the data file owner-only; the rest of the dir is 0644.
    (model_dir / (out.name + ".data")).chmod(0o644)
    return out


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    cache = Path(os.environ.get("XDG_CACHE_HOME", Path.home() / ".cache")) / "myna" / "models"
    parser.add_argument("--model-dir", type=Path, default=cache / "parakeet-tdt-0.6b-v3-fp32")
    out = convert(parser.parse_args().model_dir)
    print(f"{out}: {out.stat().st_size / 1e6:.0f} MB graph")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
