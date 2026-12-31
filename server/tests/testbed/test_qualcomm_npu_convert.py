"""The int8 export's conversion for the NPU, on a small made-up one."""

from __future__ import annotations

from pathlib import Path

import numpy as np
import pytest

onnx = pytest.importorskip("onnx")

from onnx import TensorProto, helper, numpy_helper
from onnx.reference import ReferenceEvaluator

from myna.server import qualcomm_npu_probe as probe
from myna.testbed.qualcomm_npu import convert as c
from myna.testbed.qualcomm_npu import engine

STATE, LOGITS, TOKENS, FRAMES = 6, 13, 9, 8
RNG = np.random.default_rng(5)


def _uint8(name: str, *shape: int, scale: object = 0.02) -> dict[str, np.ndarray]:
    scale = np.asarray(scale, np.float32)
    return {
        f"{name}_quantized": RNG.integers(0, 256, shape, np.uint8),
        f"{name}_scale": scale,
        f"{name}_zero_point": np.full(scale.shape, 128, np.uint8),
    }


def _floats(name: str, *shape: int) -> dict[str, np.ndarray]:
    return {name: RNG.normal(size=shape).astype(np.float32)}


def _real(source: dict[str, np.ndarray], name: str) -> np.ndarray:
    quantized = source[f"{name}_quantized"].astype(np.float32)
    return (quantized - 128) * source[f"{name}_scale"]


def _save(path: Path, nodes, inputs, outputs, constants) -> Path:
    initializers = [numpy_helper.from_array(v, k) for k, v in constants.items()]
    graph = helper.make_graph(nodes, "small", inputs, outputs, initializers)
    onnx.save(helper.make_model(graph, opset_imports=[helper.make_opsetid("", 17)]), str(path))
    return path


def _tensor(name: str, *shape: int | str, kind: int = TensorProto.FLOAT):
    return helper.make_tensor_value_info(name, kind, shape)


@pytest.fixture
def small(monkeypatch):
    for name, value in (("STATE", STATE), ("LOGITS", LOGITS), ("FRAMES", FRAMES)):
        monkeypatch.setattr(c, name, value)


def _lstm(source, first: int, x, h, cell):
    """One step of ONNX's own LSTM, which keeps the weights the other way round.
    Its reference leaves the cell state out, so that comes from the formula."""
    w, r = (_real(source, f"onnx::LSTM_{n}").transpose(0, 2, 1) for n in (first, first + 1))
    bias = source[f"onnx::LSTM_{first + 2}"]
    node = helper.make_node(
        "LSTM", ["x", "w", "r", "b", "", "h", "c"], ["", "yh"], hidden_size=STATE
    )
    names = ("x", "w", "r", "b", "h", "c")
    graph = helper.make_graph([node], "lstm", [_tensor(n) for n in names], [_tensor("yh")])
    model = helper.make_model(graph, opset_imports=[helper.make_opsetid("", 17)])
    values = (x, w, r, bias, h, cell)
    (hidden,) = ReferenceEvaluator(model).run(None, dict(zip(names, values, strict=True)))

    def gate(z):
        return 1 / (1 + np.exp(-z))

    total = x[0] @ w[0].T + h[0] @ r[0].T + bias[0, : 4 * STATE] + bias[0, 4 * STATE :]
    i, o, f, g = np.split(total, 4, axis=1)
    after = gate(f) * cell[0] + gate(i) * np.tanh(g)
    np.testing.assert_allclose(hidden[0], gate(o) * np.tanh(after), atol=1e-5)
    return hidden, after[None]


def test_the_decoder_step_is_the_two_lstms_and_the_joint(small, tmp_path):
    source = _uint8("decoder.prediction.embed.weight", TOKENS, STATE)
    for first in (205, 225):
        for name in (f"onnx::LSTM_{first}", f"onnx::LSTM_{first + 1}"):
            source |= _uint8(name, 1, STATE, 4 * STATE, scale=[0.01])
        source |= _floats(f"onnx::LSTM_{first + 2}", 1, 8 * STATE)
    source |= _uint8("onnx::MatMul_228", 1024, STATE, scale=0.001)
    source |= _uint8("onnx::MatMul_229", STATE, STATE)
    source |= _uint8("onnx::MatMul_230", STATE, LOGITS)
    source |= _floats("joint.enc.bias", STATE) | _floats("joint.pred.bias", STATE)
    source |= _floats("joint.joint_net.2.bias", LOGITS)

    c.float_joint(_save(tmp_path / "int8.onnx", [], [], [], source), tmp_path / "npu.onnx")
    model = onnx.load(str(tmp_path / "npu.onnx"))
    frame = RNG.normal(size=(1, 1024, 1)).astype(np.float32)
    h, cell = (RNG.normal(size=(2, 1, STATE)).astype(np.float32) for _ in range(2))
    feeds = {
        "encoder_outputs": frame,
        "targets": np.array([[4]], np.int32),
        "input_states_1": h,
        "input_states_2": cell,
    }
    logits, hidden, cells = ReferenceEvaluator(model).run(None, feeds)

    x = _real(source, "decoder.prediction.embed.weight")[4].reshape(1, 1, STATE)
    h0, c0 = _lstm(source, 205, x, h[:1], cell[:1])
    h1, c1 = _lstm(source, 225, h0, h[1:], cell[1:])
    encoded = frame[0, :, 0] @ _real(source, "onnx::MatMul_228") + source["joint.enc.bias"]
    predicted = h1[0, 0] @ _real(source, "onnx::MatMul_229") + source["joint.pred.bias"]
    joined = np.maximum(encoded + predicted, 0)
    expected = joined @ _real(source, "onnx::MatMul_230") + source["joint.joint_net.2.bias"]
    np.testing.assert_allclose(logits.reshape(-1), expected, rtol=1e-4, atol=1e-4)
    np.testing.assert_allclose(hidden, np.concatenate([h0, h1]), atol=1e-5)
    np.testing.assert_allclose(cells, np.concatenate([c0, c1]), atol=1e-5)
    # What the QNN provider accepts: constant shapes, no quantised operator.
    assert not any("Quant" in n.op_type or "Integer" in n.op_type for n in model.graph.node)
    assert all(d.dim_value for i in model.graph.input for d in i.type.tensor_type.shape.dim)


def _int8_encoder(path: Path) -> tuple[Path, dict[str, np.ndarray]]:
    """Every pattern of the export: a smoothed and a plain QLinearMatMul, a
    QLinearConv with a bias and a weight only dequantised."""
    width = 4
    k = {
        **_uint8("w", 128, width, scale=[0.01, 0.02, 0.03, 0.04]),
        **_uint8("conv", width, width, 3, scale=[0.01, 0.02, 0.03, 0.04]),
        **_uint8("offset", 1, width, 1),
        "smooth": RNG.uniform(0.5, 2, 128).astype(np.float32),
        "bias": RNG.integers(-50, 50, width, np.int32),
        "s": np.float32(0.05),
        "z": np.uint8(128),
    }
    at = ["s", "z"]
    conv = ["conv_quantized", "conv_scale", "conv_zero_point"]
    node = helper.make_node
    nodes = [
        node("Transpose", ["audio_signal"], ["x"], "turn", perm=[0, 2, 1]),
        node("Mul", ["x", "smooth"], ["xs"], "layer_smooth_mul"),
        node("QuantizeLinear", ["xs", *at], ["xq"], "q0"),
        node(
            "QLinearMatMul",
            ["xq", *at, "w_quantized", "w_scale", "w_zero_point", *at],
            ["yq"],
            "matmul",
        ),
        node("DequantizeLinear", ["yq", *at], ["y"], "d0"),
        node("Transpose", ["y"], ["yt"], "back", perm=[0, 2, 1]),
        node("QuantizeLinear", ["yt", *at], ["ytq"], "q1"),
        node("QLinearConv", ["ytq", *at, *conv, *at, "bias"], ["cq"], "conv", pads=[1, 1]),
        node("DequantizeLinear", ["cq", *at], ["conved"], "d1"),
        node(
            "DequantizeLinear",
            ["offset_quantized", "offset_scale", "offset_zero_point"],
            ["offset"],
            "d2",
        ),
        node("Add", ["conved", "offset"], ["moved"], "add"),
        node("QuantizeLinear", ["moved", *at], ["mq"], "q2"),
        node("QLinearMatMul", ["yq", *at, "mq", *at, *at], ["oq"], "attention"),
        node("DequantizeLinear", ["oq", *at], ["o"], "d3"),
        node("Transpose", ["o"], ["outputs"], "last", perm=[0, 2, 1]),
        node("Identity", ["length"], ["encoded_lengths"], "lengths"),
    ]
    inputs = [
        _tensor("audio_signal", "batch", 128, "time"),
        _tensor("length", "batch", kind=TensorProto.INT64),
    ]
    outputs = [
        _tensor("outputs", None, None, None),
        _tensor("encoded_lengths", "batch", kind=TensorProto.INT64),
    ]
    return _save(path, nodes, inputs, outputs, k), k


def test_the_encoder_computes_in_float_what_the_int8_one_rounds(small, tmp_path):
    path, k = _int8_encoder(tmp_path / "int8.onnx")
    model = c._Floats(onnx.load(str(path)).graph).rewrite()
    c._fix_shapes(model.graph)

    audio = RNG.normal(size=(1, 128, FRAMES)).astype(np.float32)
    feeds = {"audio_signal": audio, "length": np.array([FRAMES], np.int64)}
    got, lengths = ReferenceEvaluator(model).run(None, feeds)

    y = (audio[0].T * k["smooth"]) @ _real(k, "w")
    weight = (k["conv_quantized"].astype(np.float32) - 128) * k["conv_scale"][:, None, None]
    padded = np.pad(y.T, ((0, 0), (1, 1)))
    conved = np.array(
        [
            [np.sum(weight[out] * padded[:, t : t + 3]) for t in range(FRAMES)]
            for out in range(len(weight))
        ]
    )
    conved += (k["bias"] * k["s"] * k["conv_scale"])[:, None]
    np.testing.assert_allclose(got[0].T, y @ (conved + _real(k, "offset")[0]), rtol=1e-3, atol=1e-3)
    assert lengths == [FRAMES]
    names = {n.op_type for n in model.graph.node}
    assert not any("Linear" in name for name in names)
    # The smoothing went into the matrix.
    assert "Mul" not in names
    dims = [[d.dim_value for d in i.type.tensor_type.shape.dim] for i in model.graph.input]
    assert dims == [[1, 128, FRAMES], [1]]


def test_the_encoder_is_written_with_its_weights_beside_it(small, tmp_path):
    ort = pytest.importorskip("onnxruntime")
    path, _ = _int8_encoder(tmp_path / "int8.onnx")
    c.float_encoder(path, tmp_path / "encoder.onnx")
    session = ort.InferenceSession(
        str(tmp_path / "encoder.onnx"), providers=["CPUExecutionProvider"]
    )
    assert session.get_inputs()[0].shape == [1, 128, FRAMES]


def test_a_weight_that_is_computed_is_refused(tmp_path):
    path, _ = _int8_encoder(tmp_path / "int8.onnx")
    with pytest.raises(ValueError, match="xs is not a constant"):
        c._Floats(onnx.load(str(path)).graph)._array("xs")


@pytest.mark.parametrize(
    ("error", "stopped"),
    [(engine.NpuError("no memory"), True), (engine.NpuAbsent("not installed"), False)],
)
def test_an_error_while_compiling_keeps_the_npu_off(monkeypatch, tmp_path, error, stopped):
    def fail(_source, _runtime, config):
        assert config["ep.context_file_path"] == str(tmp_path / "out")
        raise error

    monkeypatch.setenv("XDG_STATE_HOME", str(tmp_path / "state"))
    monkeypatch.setattr(engine, "npu_session", fail)
    with pytest.raises(engine.NpuError):
        c.compile_encoder(tmp_path / "in", tmp_path / "out", tmp_path)
    assert (probe.stopped_because() is not None) == stopped


@pytest.fixture
def int8(tmp_path) -> Path:
    path = tmp_path / "int8"
    path.mkdir()
    for name in ("nemo128.onnx", "vocab.txt"):
        (path / name).write_text(name)
    return path


def test_the_model_directory_appears_whole(monkeypatch, tmp_path, int8):
    monkeypatch.setattr(c, "float_joint", lambda _source, target: target.write_text("joint"))
    monkeypatch.setattr(c, "_in_child", lambda _step, _source, target, *_: target.write_text("e"))
    c.convert(int8, tmp_path / "models/npu", tmp_path)
    made = tmp_path / "models/npu"
    assert {p.name for p in made.iterdir()} == set(probe.MODEL_FILES)
    assert list(made.parent.iterdir()) == [made]


def test_a_failed_conversion_leaves_nothing(monkeypatch, tmp_path, int8):
    def fail(*_):
        raise SystemExit("compile_encoder failed")

    monkeypatch.setattr(c, "float_joint", lambda _source, target: target.write_text("joint"))
    monkeypatch.setattr(c, "_in_child", fail)
    with pytest.raises(SystemExit):
        c.convert(int8, tmp_path / "models/npu", tmp_path)
    assert list((tmp_path / "models").iterdir()) == []


def test_a_step_runs_in_its_own_process_and_its_failure_ends_the_conversion(tmp_path):
    c._in_child(Path.touch, tmp_path / "made")
    assert (tmp_path / "made").exists()
    with pytest.raises(SystemExit, match="rmdir failed"):
        c._in_child(Path.rmdir, tmp_path / "missing")
