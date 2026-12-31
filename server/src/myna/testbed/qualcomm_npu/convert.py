"""Make the model directory the qualcomm-npu engine serves from the int8 export.

Runs on the Snapdragon laptop itself (``setup`` calls it) with the
``qualcomm-npu`` extra. It takes a few minutes and about 10 GB of memory, and
the result, 1.3 GB, only fits the QNN version and the chip that made it.

The NPU runs neither the int8 graphs' operators at a useful speed (584 ms for
10 s of audio, most of it in rescaling, against 70 ms in fp16) nor any dynamic
shape, so both networks are rebuilt in float with fixed shapes from the int8
weights and QNN runs them in fp16:

- the encoder for one 20 s window: quantisers dropped, weights unpacked, the
  SmoothQuant input scales folded into the matrices they feed, then compiled
  into a QNN context (``ep.context_enable``), which loads in 1 s where the
  graph takes minutes;
- the decoder_joint for one frame and one token: each LSTM written out as its
  matrix step. Its tensors stay [1, 1, n] and its biases constant, because the
  provider refuses a Reshape + Gemm pair that breaks either rule.

Measured against the int8 engine: server/.kb/model-evaluation.md.
"""

from __future__ import annotations

import multiprocessing
import shutil
import tempfile
from collections.abc import Callable
from pathlib import Path
from typing import Any

import numpy as np
import onnx
from onnx import TensorProto, helper, numpy_helper

from myna.server.qualcomm_npu_probe import (
    ENCODER_FILE,
    JOINT_FILE,
    after_error,
    remember_stop,
)

FRAMES = 2000  # 10 ms each
STATE = 640
LOGITS = 8198
Array = np.ndarray[Any, Any]


def _dequantized(quantized: Array, scale: Array, zero: Array, axis: int = 1) -> Array:
    if scale.size > 1:
        shape = [1] * quantized.ndim
        shape[axis] = -1
        scale, zero = scale.reshape(shape), zero.reshape(shape)
    else:
        scale, zero = scale.reshape(()), zero.reshape(())
    exact: Array = (quantized.astype(np.int32) - zero.astype(np.int32)) * scale
    return exact.astype(np.float32)


# ─── The encoder ─────────────────────────────────────────────────────────────


class _Floats:
    """The int8 encoder's graph rewritten without a quantiser."""

    def __init__(self, graph: onnx.GraphProto) -> None:
        self.graph = graph
        self.init = {i.name: i for i in graph.initializer}
        self.floats: dict[str, Array] = {}
        self.renamed: dict[str, str] = {}
        self.nodes: list[onnx.NodeProto] = []

    def const(self, name: str) -> Array | None:
        if name in self.floats:
            return self.floats[name]
        return numpy_helper.to_array(self.init[name]) if name in self.init else None

    def _array(self, name: str) -> Array:
        value = self.const(name)
        if value is None:
            raise ValueError(f"{name} is not a constant")
        return value

    def _source(self, name: str) -> str:
        while name in self.renamed:
            name = self.renamed[name]
        return name

    def _weight(self, inputs: list[str], axis: int) -> str:
        name = f"{inputs[0]}_float"
        if name not in self.floats:
            quantized, scale, zero = map(self._array, inputs)
            self.floats[name] = _dequantized(quantized, scale, zero, axis)
        return name

    def _unquantized(self, node: onnx.NodeProto) -> onnx.NodeProto:
        """A QLinearMatMul or QLinearConv as MatMul or Conv."""
        i, conv = list(node.input), node.op_type == "QLinearConv"
        inputs = [
            i[0],
            self._weight(i[3:6], axis=0 if conv else 1) if self.const(i[3]) is not None else i[3],
        ]
        if len(i) > 8:  # an int32 bias at input scale x weight scale
            name = f"{node.name}_bias"
            scale = self._array(i[1]).reshape(()) * self._array(i[4])
            self.floats[name] = (self._array(i[8]) * scale).astype(np.float32)
            inputs.append(name)
        out = helper.make_node("Conv" if conv else "MatMul", inputs, list(node.output), node.name)
        out.attribute.extend(node.attribute)
        return out

    def _fold_smoothing(self) -> None:
        """(x * s) @ W becomes x @ (diag(s) W)."""
        made_by = {n.output[0]: n for n in self.nodes}
        for node in self.nodes:
            weight = self.const(node.input[1]) if node.op_type == "MatMul" else None
            mul = made_by.get(node.input[0])
            if weight is None or mul is None or "smooth_mul" not in mul.name:
                continue
            k = 1 if self.const(mul.input[1]) is not None else 0
            name = f"{node.name}_folded"
            scale = self._array(mul.input[k]).reshape(-1, 1)
            self.floats[name] = (weight * scale).astype(np.float32)
            node.input[0], node.input[1] = mul.input[1 - k], name

    def rewrite(self) -> onnx.ModelProto:
        for node in self.graph.node:
            if node.op_type in ("QLinearMatMul", "QLinearConv"):
                self.nodes.append(self._unquantized(node))
            elif node.op_type == "DequantizeLinear" and node.input[0] in self.init:
                axis = next((a.i for a in node.attribute if a.name == "axis"), 1)
                self.renamed[node.output[0]] = self._weight(list(node.input), axis)
            elif node.op_type in ("QuantizeLinear", "DequantizeLinear"):
                self.renamed[node.output[0]] = node.input[0]
            else:
                self.nodes.append(node)
        for node in self.nodes:
            for k, name in enumerate(node.input):
                node.input[k] = self._source(name)
        self._fold_smoothing()
        self._prune()
        used = {name for node in self.nodes for name in node.input}
        constants = [i for i in self.graph.initializer if i.name in used]
        constants += [numpy_helper.from_array(v, k) for k, v in self.floats.items() if k in used]
        graph = helper.make_graph(
            self.nodes, "encoder", list(self.graph.input), list(self.graph.output), constants
        )
        return helper.make_model(graph, opset_imports=[helper.make_opsetid("", 17)], ir_version=8)

    def _prune(self) -> None:
        """Drop the smoothing steps nothing reads any more."""
        outputs = {o.name for o in self.graph.output}
        while True:
            used = {name for node in self.nodes for name in node.input} | outputs
            kept = [n for n in self.nodes if any(o in used for o in n.output)]
            if len(kept) == len(self.nodes):
                return
            self.nodes = kept


def _fix_shapes(graph: onnx.GraphProto) -> None:
    for value, dims in ((graph.input[0], (1, 128, FRAMES)), (graph.input[1], (1,))):
        for dim, size in zip(value.type.tensor_type.shape.dim, dims, strict=True):
            dim.Clear()
            dim.dim_value = size
    for value in graph.output:
        for dim in value.type.tensor_type.shape.dim:
            dim.Clear()
    del graph.value_info[:]


def float_encoder(source: Path, target: Path) -> None:
    """``source`` in float with fixed shapes; ONNX Runtime folds what the
    fixed shape makes constant."""
    import onnxruntime as ort

    model = onnx.load(str(source))
    rewritten = _Floats(model.graph).rewrite()
    _fix_shapes(rewritten.graph)
    raw = target.with_name("raw.onnx")
    onnx.save(rewritten, str(raw), save_as_external_data=True, location=f"{raw.name}.data")
    del model, rewritten
    options = ort.SessionOptions()
    options.graph_optimization_level = ort.GraphOptimizationLevel.ORT_ENABLE_BASIC
    options.optimized_model_filepath = str(target)
    prefix = "session.optimized_model_external_initializers_"
    options.add_session_config_entry(f"{prefix}file_name", f"{target.name}.data")
    options.add_session_config_entry(f"{prefix}min_size_in_bytes", "1024")
    ort.InferenceSession(str(raw), options, providers=["CPUExecutionProvider"])


def compile_encoder(source: Path, target: Path, runtime: Path) -> None:
    """The QNN context of ``source``, made on the NPU."""
    from myna.testbed.qualcomm_npu.engine import NpuAbsent, NpuError, npu_session

    context = {
        "ep.context_enable": "1",
        "ep.context_embed_mode": "0",
        "ep.context_file_path": str(target),
    }
    try:
        npu_session(source, runtime, context)
    except NpuAbsent:
        raise
    except NpuError as exc:
        remember_stop(after_error(exc))
        raise


# ─── The decoder_joint ───────────────────────────────────────────────────────


class _Joint:
    """decoder_joint for one frame and one token, in float."""

    def __init__(self, source: Path) -> None:
        graph = onnx.load(str(source)).graph
        self.source = {i.name: numpy_helper.to_array(i) for i in graph.initializer}
        self.constants: dict[str, Array] = {}
        self.nodes: list[onnx.NodeProto] = []

    def _const(self, name: str, value: Array) -> str:
        self.constants[name] = value
        return name

    def _op(self, kind: str, inputs: list[str], *outputs: str, **attributes: Any) -> str:
        self.nodes.append(
            helper.make_node(kind, inputs, list(outputs), f"{outputs[0]}_n", **attributes)
        )
        return outputs[0]

    def _float(self, name: str) -> Array:
        parts = (self.source[f"{name}_{part}"] for part in ("quantized", "scale", "zero_point"))
        return _dequantized(*parts)

    def _linear(self, x: str, weight: str, bias: str, out: str) -> str:
        product = self._op(
            "MatMul", [x, self._const(f"{out}_w", self._float(weight))], f"{out}_product"
        )
        return self._op("Add", [product, self._const(f"{out}_b", self.source[bias])], out)

    def _lstm(self, k: int, x: str, names: tuple[str, str, str]) -> tuple[str, str]:
        """One LSTM step from ``x`` and states h{k}, c{k}: (hidden, cell)."""
        w, r = (self._float(name)[0] for name in names[:2])  # stored transposed
        bias = self.source[names[2]][0]
        gates = 4 * STATE
        both = self._op("Concat", [x, f"h{k}"], f"xh{k}", axis=2)
        product = self._op(
            "MatMul", [both, self._const(f"wr{k}", np.concatenate([w, r]))], f"product{k}"
        )
        total = self._op(
            "Add", [product, self._const(f"b{k}", bias[:gates] + bias[gates:])], f"gates{k}"
        )
        sizes = self._const("gate_sizes", np.full(4, STATE, np.int64))
        # ONNX's order: input, output, forget, cell.
        self._op("Split", [total, sizes], f"i{k}", f"o{k}", f"f{k}", f"g{k}", axis=2)
        fresh = self._op(
            "Mul",
            [self._op("Sigmoid", [f"i{k}"], f"si{k}"), self._op("Tanh", [f"g{k}"], f"tg{k}")],
            f"fresh{k}",
        )
        kept = self._op("Mul", [self._op("Sigmoid", [f"f{k}"], f"sf{k}"), f"c{k}"], f"kept{k}")
        cell = self._op("Add", [kept, fresh], f"cell{k}")
        hidden = self._op(
            "Mul",
            [self._op("Sigmoid", [f"o{k}"], f"so{k}"), self._op("Tanh", [cell], f"tc{k}")],
            f"hidden{k}",
        )
        return hidden, cell

    def build(self) -> onnx.ModelProto:
        table = self._const("embed", self._float("decoder.prediction.embed.weight"))
        x = self._op("Gather", [table, "targets"], "embedded")
        halves = self._const("halves", np.array([1, 1], np.int64))
        self._op("Split", ["input_states_1", halves], "h0", "h1", axis=0)
        self._op("Split", ["input_states_2", halves], "c0", "c1", axis=0)
        hidden, cells = [], []
        for k, first in enumerate((205, 225)):
            names = (f"onnx::LSTM_{first}", f"onnx::LSTM_{first + 1}", f"onnx::LSTM_{first + 2}")
            x, cell = self._lstm(k, x, names)
            hidden.append(x)
            cells.append(cell)
        self._op("Concat", hidden, "output_states_1", axis=0)
        self._op("Concat", cells, "output_states_2", axis=0)
        frame = self._op("Transpose", ["encoder_outputs"], "frame", perm=[0, 2, 1])
        encoded = self._linear(frame, "onnx::MatMul_228", "joint.enc.bias", "encoded")
        predicted = self._linear(x, "onnx::MatMul_229", "joint.pred.bias", "predicted")
        joined = self._op("Relu", [self._op("Add", [encoded, predicted], "sum")], "joined")
        logits = self._linear(joined, "onnx::MatMul_230", "joint.joint_net.2.bias", "logits")
        shape = self._const("shape", np.array([1, 1, 1, LOGITS], np.int64))
        self._op("Reshape", [logits, shape], "outputs")
        return self._model()

    def _model(self) -> onnx.ModelProto:
        def value(name: str, *shape: int, kind: int = TensorProto.FLOAT) -> onnx.ValueInfoProto:
            return helper.make_tensor_value_info(name, kind, shape)

        graph = helper.make_graph(
            self.nodes,
            "decoder_joint",
            [
                value("encoder_outputs", 1, 1024, 1),
                value("targets", 1, 1, kind=TensorProto.INT32),
                value("input_states_1", 2, 1, STATE),
                value("input_states_2", 2, 1, STATE),
            ],
            [
                value("outputs", 1, 1, 1, LOGITS),
                value("output_states_1", 2, 1, STATE),
                value("output_states_2", 2, 1, STATE),
            ],
            [numpy_helper.from_array(v, k) for k, v in self.constants.items()],
        )
        model = helper.make_model(graph, opset_imports=[helper.make_opsetid("", 17)], ir_version=8)
        onnx.checker.check_model(model, full_check=True)
        return model


def float_joint(source: Path, target: Path) -> None:
    onnx.save(_Joint(source).build(), str(target))


def _in_child(step: Callable[..., None], *args: Path) -> None:
    """Run ``step`` in a process of its own, so its memory is back before the
    next. No time limit and never killed: it may be waiting on the NPU."""
    process = multiprocessing.get_context("spawn").Process(target=step, args=args)
    process.start()
    process.join()
    if process.exitcode != 0:
        raise SystemExit(f"{step.__name__} failed")


def convert(int8_dir: Path, out_dir: Path, runtime: Path) -> None:
    """Write ``out_dir``, a directory that does not exist yet, whole or not at all."""
    out_dir.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=out_dir.parent, prefix=".parakeet-npu-") as scratch:
        work, made = Path(scratch), Path(scratch) / "model"
        made.mkdir()
        for name in ("nemo128.onnx", "vocab.txt"):
            shutil.copyfile(int8_dir / name, made / name)
        float_joint(int8_dir / "decoder_joint-model.int8.onnx", made / JOINT_FILE)
        encoder = work / "encoder.onnx"
        _in_child(float_encoder, int8_dir / "encoder-model.int8.onnx", encoder)
        _in_child(compile_encoder, encoder, made / ENCODER_FILE, runtime)
        made.rename(out_dir)
