"""The ctypes binding to libmyna_npu_whisper.so, against a fake library."""

from __future__ import annotations

import ctypes

import numpy as np
import pytest

from myna.testbed.amd_npu import engine as e
from myna.testbed.amd_npu.frontend import N_FRAMES, N_MELS


class _Entry:
    """A function ctypes can set argtypes and restype on."""

    def __init__(self, fn):
        self._fn = fn

    def __call__(self, *args):
        return self._fn(*args)


class FakeShim:
    """libmyna_npu_whisper.so's entry points as ctypes would call them."""

    def __init__(self, *, abi=1, create_error=None, load_error=None, vocab=51872):
        self.abi, self.create_error, self.load_error, self.vocab = (
            abi,
            create_error,
            load_error,
            vocab,
        )
        self.calls: list[tuple] = []
        self.destroyed = 0
        for name in dir(type(self)):
            if name.startswith("mnw_"):
                setattr(self, name, _Entry(getattr(self, name)))

    def _fail(self, err, message):
        err.value = message.encode()
        return -1

    def mnw_abi_version(self):
        return self.abi

    def mnw_flm_version(self):
        return b"v1.0.8"

    def mnw_create(self, root, handle, err, err_len):
        self.calls.append(("create", root))
        if self.create_error:
            return self._fail(err, self.create_error)
        handle._obj.value = 0x1234
        return 0

    def mnw_load(self, handle, model_dir, xclbin_set, max_ctx, err, err_len):
        import os

        self.calls.append(("load", model_dir, xclbin_set, max_ctx))
        self.dequant_cache = os.environ.get("WHISPER_CACHE_DEQUANT")
        if self.load_error:
            return self._fail(err, self.load_error)
        return 0

    def mnw_vocab_size(self, handle):
        return self.vocab

    @staticmethod
    def _engine(handle, err, err_len):
        """The handle mnw_create made and the caller's error buffer."""
        assert handle.value == 0x1234
        assert isinstance(err, ctypes.Array)
        assert err_len == len(err) == 512

    def mnw_encode(self, handle, mel, n, err, err_len):
        self._engine(handle, err, err_len)
        bits = (ctypes.c_uint16 * n).from_address(mel)
        self.calls.append(("encode", n, bits[0], bits[n - 1]))
        return 0

    def mnw_decode_step(self, handle, token, logits, n, err, err_len):
        self._engine(handle, err, err_len)
        self.calls.append(("step", token))
        if token < 0:
            return self._fail(err, "")
        out = np.ctypeslib.as_array((ctypes.c_float * n).from_address(logits))
        out[:] = 0
        out[token] = 1.0
        return 0

    def mnw_reset(self, handle, err, err_len):
        self._engine(handle, err, err_len)
        self.calls.append(("reset",))
        return 0

    def mnw_destroy(self, handle):
        self.destroyed += 1


@pytest.fixture(autouse=True)
def _environment(monkeypatch):
    """The engine sets WHISPER_CACHE_DEQUANT; each test starts without it and
    leaves the process as it found it."""
    monkeypatch.setenv("WHISPER_CACHE_DEQUANT", "")
    monkeypatch.delenv("WHISPER_CACHE_DEQUANT")


@pytest.fixture
def runtime(tmp_path):
    (tmp_path / "rt" / "xclbins" / e.XCLBIN_SET).mkdir(parents=True)
    return tmp_path / "rt"


def _engine(runtime, shim, model="/m/model-large-v3-turbo-npu"):
    loaded = []

    def load(path):
        loaded.append(path)
        return shim

    from pathlib import Path

    engine = e.NpuEngine(runtime, Path(model), load_library=load)
    return engine, loaded


def test_the_engine_loads_the_shim_from_the_runtime_and_names_the_kernels(runtime):
    shim = FakeShim()
    engine, loaded = _engine(runtime, shim)

    assert loaded == [str(runtime / "lib" / e.SHIM)]
    assert shim.calls == [
        ("create", str(runtime).encode()),
        ("load", b"/m/model-large-v3-turbo-npu", e.XCLBIN_SET.encode(), 448),
    ]
    assert engine.flm_version == "v1.0.8"


def test_the_engine_passes_bf16_bits_and_returns_logits(runtime):
    shim = FakeShim()
    engine, _ = _engine(runtime, shim)
    mel = np.full((N_MELS, N_FRAMES), 0xBFC0, np.int64)  # any integer array of bits
    mel[-1, -1] = 0x3F80

    engine.encode(mel)
    logits = engine.step(7)
    engine.reset()

    n = N_MELS * N_FRAMES
    assert shim.calls[2:] == [("encode", n, 0xBFC0, 0x3F80), ("step", 7), ("reset",)]
    assert logits.shape == (51872,)
    assert logits[7] == 1.0
    assert logits.sum() == 1.0


def test_the_engine_refuses_a_mel_of_the_wrong_shape(runtime):
    engine, _ = _engine(runtime, FakeShim())
    with pytest.raises(ValueError, match="128x3000"):
        engine.encode(np.zeros((80, 3000), np.uint16))


def test_close_destroys_once(runtime):
    shim = FakeShim()
    engine, _ = _engine(runtime, shim)
    engine.close()
    engine.close()
    assert shim.destroyed == 1


@pytest.mark.parametrize(
    ("shim", "message"),
    [
        (FakeShim(abi=2), "speaks ABI 2"),
        (FakeShim(create_error="HRX device init failed"), "HRX device init failed"),
        (FakeShim(load_error="missing /m/config.json"), "missing /m/config.json"),
    ],
)
def test_engine_failures_say_why(runtime, shim, message):
    with pytest.raises(e.NpuError, match=message):
        _engine(runtime, shim)
    if shim.load_error:
        assert shim.destroyed == 1, "a failed load frees the device"


def test_a_failed_step_without_a_message_still_says_it_failed(runtime):
    engine, _ = _engine(runtime, FakeShim())
    with pytest.raises(e.NpuError, match="NPU call failed"):
        engine.step(-1)


def test_missing_kernels_and_a_missing_shim_are_npu_errors(tmp_path, runtime):
    from pathlib import Path

    with pytest.raises(e.NpuError, match="no NPU kernels"):
        e.NpuEngine(tmp_path / "nothing", Path("/m"))

    def unloadable(path):
        raise OSError(f"{path}: cannot open shared object file")

    with pytest.raises(e.NpuError, match="cannot load the NPU runtime"):
        e.NpuEngine(runtime, Path("/m"), load_library=unloadable)


def test_the_encoder_weight_cache_is_off_unless_asked_for(runtime, monkeypatch):
    shim = FakeShim()
    _engine(runtime, shim)
    assert shim.dequant_cache == "0", "1.3 GiB of RAM for 0.17 s is not worth it"

    monkeypatch.setenv("WHISPER_CACHE_DEQUANT", "1")
    shim = FakeShim()
    _engine(runtime, shim)
    assert shim.dequant_cache == "1"
