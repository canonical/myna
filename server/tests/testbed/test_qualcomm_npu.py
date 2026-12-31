"""The Snapdragon NPU engine without the NPU: fake sessions behind the real
decode loop, and a fake model behind the real adapter."""

from __future__ import annotations

import asyncio
import sys
import threading
from types import SimpleNamespace

import pytest

np = pytest.importorskip("numpy", reason="adapter extras not installed")

from myna.core import (
    AudioFormat,
    PcmChunk,
    SessionConfig,
    TranscriptionDone,
    TranscriptionError,
)
from myna.server import hardware
from myna.server import qualcomm_npu_probe as probe
from myna.server.cli import (
    build_adapter,
    build_parser,
    build_pool,
    effective_settings,
    resolve_args,
)
from myna.testbed import parakeet
from myna.testbed.keyword_acoustic import tdt_log_likelihood
from myna.testbed.qualcomm_npu import ARM_S, FORCE_CUT_S, QualcommNpuParakeetAdapter, engine
from myna.testbed.qualcomm_npu.engine import NpuAbsent, NpuError, ParakeetNpu


@pytest.fixture(autouse=True)
def own_state(tmp_path, monkeypatch):
    """A remembered NPU error would keep this user off the real NPU."""
    monkeypatch.setenv("XDG_STATE_HOME", str(tmp_path / "state"))


FORMAT = AudioFormat(sample_rate_hz=16_000, channels=1, sample_width_bytes=2)
VOCAB, BLANK, WIDTH = 4, 3, 4 + 5


class _Session:
    """A session that records its feeds and answers with ``script(feeds)``."""

    def __init__(self, script, shape=(1, 128, 2000), profiling=False):
        self.script, self.shape, self.feeds, self.ended = script, shape, [], 0
        self.profiling = profiling

    def run(self, _outputs, feeds, _options=None):
        self.feeds.append({k: np.array(v) for k, v in feeds.items()})
        return self.script(feeds)

    def get_inputs(self):
        return [SimpleNamespace(shape=self.shape)]

    def get_outputs(self):
        return [SimpleNamespace(shape=(1, 1, 1, WIDTH))]

    def get_session_options(self):
        return SimpleNamespace(enable_profiling=self.profiling)

    def end_profiling(self):
        self.ended += 1


def _encode(feeds):
    frames = -(-int(feeds["length"][0]) // 8)
    return [np.zeros((1, 1024, 250), np.float32), np.array([frames])]


def _joint(feeds):
    """Logits that depend on frame, token and state, and a state that counts tokens."""
    token, h = int(feeds["targets"][0, 0]), feeds["input_states_1"]
    seed = float(feeds["encoder_outputs"][0, 0, 0]) + 0.3 * token + 0.7 * float(h[0, 0, 0])
    logits = np.sin(np.arange(WIDTH, dtype=np.float32) * (seed + 1))
    return [logits.reshape(1, 1, 1, WIDTH), h + token + 1, feeds["input_states_2"]]


@pytest.fixture
def npu(tmp_path, monkeypatch):
    (tmp_path / "vocab.txt").write_text("▁a 0\nb 1\nc 2\n<blk> 3\n")
    sessions = {
        engine.ENCODER_FILE: _Session(_encode),
        engine.JOINT_FILE: _Session(_joint),
    }
    opened = []

    def open_session(path, _runtime):
        opened.append(path.name)
        return sessions[path.name]

    monkeypatch.setattr(engine, "npu_session", open_session)

    def mel(_outputs, feeds):
        frames = feeds["waveforms"].shape[-1] // 160 + 1
        return [np.ones((1, 128, frames), np.float32), np.array([frames])]

    monkeypatch.setattr(engine, "_preprocessor", lambda _dir: SimpleNamespace(run=mel))
    model = ParakeetNpu(str(tmp_path), tmp_path)
    yield SimpleNamespace(
        model=model,
        encoder=sessions[engine.ENCODER_FILE],
        joint=sessions[engine.JOINT_FILE],
        sessions=sessions,
        opened=opened,
        dir=tmp_path,
    )
    model.close()


def test_the_encoder_always_gets_a_full_window_and_the_true_length(npu):
    npu.model.transcribe(np.zeros(16_000, np.float32))
    (feeds,) = npu.encoder.feeds
    assert feeds["audio_signal"].shape == (1, 128, 2000)
    assert feeds["length"].tolist() == [101]
    assert feeds["audio_signal"][..., :101].all()
    assert not feeds["audio_signal"][..., 101:].any()


def test_the_joint_gets_one_frame_one_token_and_no_length(npu):
    npu.model.transcribe(np.zeros(16_000, np.float32))
    assert npu.joint.feeds
    for feeds in npu.joint.feeds:
        assert set(feeds) == {"encoder_outputs", "targets", "input_states_1", "input_states_2"}
        assert feeds["encoder_outputs"].shape == (1, 1024, 1)
        assert feeds["targets"].shape == (1, 1)


def test_the_longest_window_fits_and_a_longer_one_is_cut(npu, monkeypatch):
    monkeypatch.setattr(ParakeetNpu, "_decode_sequence", lambda *_a, **_k: ([" x"], [0.5]))
    npu.model.transcribe(np.zeros(npu.model.max_samples, np.float32))
    assert [f["length"][0] for f in npu.encoder.feeds] == [2000]

    samples = np.ones(22 * 16_000, np.float32)
    samples[10 * 16_000 : 10 * 16_000 + 1600] = 0
    tokens, times = npu.model.transcribe(samples)
    assert len(npu.encoder.feeds) == 3
    assert tokens == [" x", " x"]
    assert times[1] == pytest.approx(10.5, abs=0.1)


def test_the_state_after_a_prefix_is_fed_token_by_token(npu):
    state, _ = npu.model._decoder_state([BLANK, 1, 2])
    assert state[0, 0, 0] == (BLANK + 1) + 2 + 3
    assert [int(f["targets"][0, 0]) for f in npu.joint.feeds] == [BLANK, 1, 2]
    assert not npu.model._decoder_state([])[0].any()


def test_the_keyword_score_is_the_whole_grids(npu):
    """Cell (t, u) is frame t after the first u labels, as in one grid call."""
    window = np.random.default_rng(1).random((1, 1024, 6), np.float32)
    zero = np.zeros((2, 1, 640), np.float32)
    labels = [0, 2]
    grid = np.empty((6, 3, WIDTH), np.float32)
    state = zero
    for u, token in enumerate([BLANK, *labels]):
        for t in range(6):
            grid[t, u], after, _ = (
                np.squeeze(x) if k == 0 else x
                for k, x in enumerate(
                    _joint(
                        {
                            "encoder_outputs": window[:, :, t : t + 1],
                            "targets": np.array([[token]]),
                            "input_states_1": state,
                            "input_states_2": zero,
                        }
                    )
                )
            )
        state = after
    score = npu.model._tdt_score(window, BLANK, labels, (zero, zero))
    assert score == pytest.approx(tdt_log_likelihood(grid, labels, VOCAB, BLANK))


def test_a_failed_run_raises_and_never_moves_to_the_cpu(npu):
    def fail(_feeds):
        raise RuntimeError("QNN graph execute error 6001")

    npu.encoder.script = fail
    with pytest.raises(NpuError, match="6001"):
        npu.model.transcribe(np.zeros(16_000, np.float32))
    assert npu.model.device == "npu"
    assert len(npu.encoder.feeds) == 1


def test_a_display_decode_of_a_finished_utterance_skips_the_npu(npu):
    done = threading.Event()
    done.set()
    words = npu.model.transcribe_words(np.zeros(16_000, np.float32), display=True, finishing=done)
    assert words == []
    assert not npu.encoder.feeds


def test_the_joint_opens_first_and_a_refused_encoder_leaves_nothing_open(npu, monkeypatch):
    assert npu.opened == [engine.JOINT_FILE, engine.ENCODER_FILE]

    def refuse(path, _runtime):
        if path.name == engine.ENCODER_FILE:
            raise NpuError("refused")
        return npu.joint

    monkeypatch.setattr(engine, "npu_session", refuse)
    with pytest.raises(NpuError, match="refused"):
        ParakeetNpu(str(npu.dir), npu.dir)


def test_close_ends_the_profile_and_refuses_later_runs(npu):
    npu.encoder.profiling = True
    npu.model.close()
    npu.model.close()
    assert (npu.encoder.ended, npu.joint.ended) == (1, 0)
    with pytest.raises(NpuError, match="closed"):
        npu.model.transcribe(np.zeros(16_000, np.float32))


# ─── The session the provider is asked for ───────────────────────────────────


class _Options:
    def __init__(self):
        self.entries, self.devices, self.provider = {}, None, None

    def add_session_config_entry(self, key, value):
        self.entries[key] = value

    def add_provider_for_devices(self, devices, options):
        self.devices, self.provider = devices, options


@pytest.fixture
def runtime(monkeypatch):
    """Stand-ins for onnxruntime and onnxruntime_qnn."""
    state = SimpleNamespace(registered=0, npus=1, sessions=[], error=None)

    class Session:
        def __init__(self, path, options):
            if state.error is not None:
                raise state.error
            self.path, self.options, self.fallback = path, options, True
            state.sessions.append(self)

        def disable_fallback(self):
            self.fallback = False

    def register(_name, _path):
        state.registered += 1

    def devices():
        kinds = ["cpu", *["npu"] * state.npus]
        found = [
            SimpleNamespace(ep_name="QNN", device=SimpleNamespace(type=k), kind=k) for k in kinds
        ]
        return found if state.registered else found[:1]

    ort = SimpleNamespace(
        InferenceSession=Session,
        SessionOptions=_Options,
        OrtHardwareDeviceType=SimpleNamespace(NPU="npu"),
        get_ep_devices=devices,
        register_execution_provider_library=register,
    )
    qnn = SimpleNamespace(
        EP_NAME="QNN",
        __file__="/site/onnxruntime_qnn/__init__.py",
        get_library_path=lambda: "lib",
        get_qnn_htp_path=lambda: "htp",
    )
    monkeypatch.setitem(sys.modules, "onnxruntime", ort)
    monkeypatch.setitem(sys.modules, "onnxruntime_qnn", qnn)
    monkeypatch.setenv("DSP_LIBRARY_PATH", "")
    monkeypatch.delenv("MYNA_ORT_PROFILE", raising=False)
    return state


def test_both_cpu_fallbacks_are_off(runtime, tmp_path):
    session = engine.npu_session(tmp_path / "m.onnx", tmp_path)
    assert session.options.entries["session.disable_cpu_ep_fallback"] == "1"
    assert session.fallback is False
    assert [d.kind for d in session.options.devices] == ["npu"]
    assert session.options.provider["backend_path"] == "htp"
    assert engine.os.environ["DSP_LIBRARY_PATH"] == f"{tmp_path}/dsp;/site/onnxruntime_qnn"


def test_the_provider_is_registered_once(runtime, tmp_path):
    for _ in range(2):
        engine.npu_session(tmp_path / "m.onnx", tmp_path)
    assert runtime.registered == 1


def test_no_npu_and_a_refused_model_are_npu_errors(runtime, tmp_path):
    runtime.npus = 0
    with pytest.raises(NpuError, match="finds no NPU"):
        engine.npu_session(tmp_path / "m.onnx", tmp_path)
    runtime.npus, runtime.error = 1, RuntimeError("nodes assigned to the CPU")
    with pytest.raises(NpuError, match=r"m\.onnx did not load: nodes assigned"):
        engine.npu_session(tmp_path / "m.onnx", tmp_path)


def test_a_missing_package_is_an_npu_error(runtime, monkeypatch, tmp_path):
    monkeypatch.setitem(sys.modules, "onnxruntime_qnn", None)
    with pytest.raises(NpuError, match="onnxruntime-qnn is not installed"):
        engine.npu_session(tmp_path / "m.onnx", tmp_path)


# ─── The adapter ─────────────────────────────────────────────────────────────


class _Model:
    gpu_unavailable = False
    device = "npu"

    def __init__(self, *_args, error=None):
        self.error, self.closed, self.lengths = error, 0, []
        self.pressure_monitor = SimpleNamespace(
            begin_session=lambda: None, observe_decode=lambda *_: None
        )

    def keyword_bias(self, _keywords):
        return None

    def transcribe_words(self, samples, _bias=None, **_kwargs):
        if self.error is not None:
            raise self.error
        self.lengths.append(len(samples) / 16_000)
        return [parakeet.Word(" hello", 0.0, 0.5)]

    def close(self):
        self.closed += 1


def _adapter(models=None, **kwargs):
    made = []

    def factory(model_dir, runtime_dir):
        model = models.pop(0) if models else _Model()
        if isinstance(model, Exception):
            raise model
        made.append(model)
        return model

    checks = {
        "device_check": lambda: None,
        "files_check": lambda _m, _r: None,
        "known_answer": lambda _model: None,
    }
    return QualcommNpuParakeetAdapter(
        "/m/parakeet-npu", "/r", model_factory=factory, **{**checks, **kwargs}
    ), made


async def _dictate(adapter, seconds=1.0, **config):
    events = []

    async def audio():
        for _ in range(int(seconds * 2)):
            yield PcmChunk(b"\x00\x10" * 8000, FORMAT)

    async def emit(event):
        events.append(event)

    await adapter.run_session(SessionConfig(audio_format=FORMAT, **config), audio(), emit)
    return events


async def test_a_dictation_ends_in_its_text():
    adapter, _ = _adapter()
    events = await _dictate(adapter)
    assert isinstance(events[-1], TranscriptionDone)
    assert events[-1].text.strip() == "hello"


@pytest.mark.parametrize("streaming", [False, True])
async def test_no_region_outgrows_the_window(streaming):
    adapter, made = _adapter(streaming=streaming, stream_force_cut_s=60.0, stream_arm_s=15.0)
    await _dictate(adapter, seconds=70)
    assert max(made[0].lengths) <= FORCE_CUT_S + 1.0


@pytest.mark.parametrize(
    ("checks", "reason"),
    [
        ({"device_check": lambda: "it is off"}, "it is off"),
        ({"files_check": lambda _m, _r: "x is missing"}, "x is missing"),
        ({"known_answer": lambda _model: "it heard '!!!'"}, "it heard '!!!'"),
    ],
)
async def test_a_refusal_fails_every_dictation_with_its_reason(checks, reason):
    adapter, made = _adapter(**checks)
    await adapter.verify()
    for _ in range(2):
        last = (await _dictate(adapter))[-1]
        assert isinstance(last, TranscriptionError)
        assert last.message == f"no usable Qualcomm NPU: {reason}"
    assert len(made) <= 1
    assert all(m.closed == 1 for m in made)


async def test_verify_closes_its_model_and_checks_only_once():
    asked = []
    adapter, made = _adapter(known_answer=lambda model: asked.append(model))
    await adapter.verify()
    assert made[0].closed == 1
    await _dictate(adapter)
    assert len(asked) == 1
    assert len(made) == 2


async def test_a_dictation_during_the_check_gets_a_model_of_its_own():
    gate = threading.Event()
    adapter, made = _adapter(known_answer=lambda _model: gate.wait(5) and None)
    verifying = asyncio.ensure_future(adapter.verify())
    await asyncio.sleep(0.05)
    dictating = asyncio.ensure_future(_dictate(adapter))
    await asyncio.sleep(0.05)
    gate.set()
    events, _ = await asyncio.gather(dictating, verifying)
    assert isinstance(events[-1], TranscriptionDone)
    assert [m.closed for m in made] == [1, 0]


async def test_an_npu_error_stops_the_engine_until_a_restart():
    """No second try: a failed mapping followed by another can crash the kernel."""
    adapter, made = _adapter([_Model(error=NpuError("a run failed: 6001"))])
    first, second = (await _dictate(adapter))[-1], (await _dictate(adapter))[-1]
    assert "a run failed: 6001" in first.message
    assert "Restart the computer" in first.message
    assert second.message == first.message
    assert [m.closed for m in made] == [1]
    assert "a run failed: 6001" in probe.stopped_because()


async def test_a_missing_package_stops_only_this_process():
    adapter, _ = _adapter([NpuAbsent("onnxruntime-qnn is not installed")])
    message = (await _dictate(adapter))[-1].message
    assert message == "no usable Qualcomm NPU: onnxruntime-qnn is not installed"
    assert probe.stopped_because() is None


async def test_an_engine_auto_has_just_checked_is_not_checked_again():
    asked = []
    adapter, made = _adapter(verified=True, known_answer=lambda model: asked.append(model))
    await adapter.verify()
    assert not made
    await _dictate(adapter)
    assert (len(made), asked) == (1, [])


async def test_a_model_that_does_not_load_is_not_loaded_again():
    adapter, made = _adapter([NpuError("encoder did not load")])
    first, second = (await _dictate(adapter))[-1], (await _dictate(adapter))[-1]
    assert "encoder did not load" in first.message
    assert second.message == first.message
    assert not made


async def test_another_error_is_the_parents_and_does_not_stop_the_engine():
    adapter, _ = _adapter([_Model(error=ValueError("odd"))])
    assert (await _dictate(adapter))[-1].message == "ValueError: odd"
    assert adapter._unusable is None


async def test_unload_closes_once_and_the_next_dictation_loads_again():
    adapter, made = _adapter()
    await _dictate(adapter)
    await adapter.unload()
    await adapter.unload()
    await _dictate(adapter)
    assert [m.closed for m in made] == [1, 0]


def test_it_reports_the_npu():
    adapter, _ = _adapter()
    assert adapter.candidate.engine == "qualcomm-npu"
    runtime = adapter.capabilities().runtime
    assert (runtime["execution_provider"], runtime["device"]) == ("QNNExecutionProvider", "npu")


# ─── The command line ────────────────────────────────────────────────────────


def _args(*argv):
    args = build_parser().parse_args(["--socket", "/run/x.sock", *argv])
    resolve_args(args, {})
    return args


NPU = ("--adapter", "qualcomm-npu", "--model", "/m", "--npu-runtime", "/r")


def test_the_command_line_builds_it_with_its_own_cuts():
    adapter = build_adapter(_args(*NPU))
    assert isinstance(adapter, QualcommNpuParakeetAdapter)
    assert adapter.streaming
    assert (adapter._stream_arm_s, adapter._stream_force_cut_s) == (ARM_S, FORCE_CUT_S)


@pytest.mark.parametrize(
    ("argv", "message"),
    [
        (("--adapter", "qualcomm-npu", "--npu-runtime", "/r"), "--model"),
        (("--adapter", "qualcomm-npu", "--model", "/m"), "--npu-runtime"),
        ((*NPU, "--language-guard-model", "/g"), "language guard"),
    ],
)
def test_an_incomplete_command_line_is_refused(argv, message):
    with pytest.raises(ValueError, match=message):
        build_adapter(_args(*argv))


AUTO = ("--adapter", "parakeet", "--device", "auto", "--npu-model", "/m", "--npu-runtime", "/r")


def test_auto_takes_a_usable_npu(monkeypatch):
    monkeypatch.setattr(hardware, "qualcomm_npu_unusable", lambda _m, _r: None)
    args = _args(*AUTO, "--language-guard-model", "/g")
    assert (args.adapter, args.model, args.language_guard_model) == ("qualcomm-npu", "/m", None)
    assert args.stream_force_cut_s == FORCE_CUT_S
    assert build_adapter(args)._verified


def test_an_idle_npu_is_given_back_while_a_cpu_engine_stays_loaded(monkeypatch):
    monkeypatch.setattr(hardware, "cuda_unusable", lambda _v: "no NVIDIA driver")
    for refused, idle in ((None, 300.0), ("it is off", 0.0)):
        monkeypatch.setattr(hardware, "qualcomm_npu_unusable", lambda *_paths, r=refused: r)
        assert _args(*AUTO).sleep_idle_seconds == idle


def test_auto_falls_to_the_cpu_and_says_why(monkeypatch, caplog):
    monkeypatch.setattr(hardware, "qualcomm_npu_unusable", lambda _m, _r: "it is off")
    monkeypatch.setattr(hardware, "cuda_unusable", lambda _v: "no NVIDIA driver")
    with caplog.at_level("INFO"):
        args = _args(*AUTO)
    assert (args.adapter, args.device) == ("parakeet", "cpu")
    assert "not using the NPU: it is off" in caplog.text
    assert build_pool(args).capabilities().runtime["npu_refused"] == "it is off"


def test_print_config_only_glances_at_the_npu(monkeypatch, tmp_path):
    monkeypatch.setattr(hardware, "qualcomm_npu_unusable", lambda *_: pytest.fail("a check"))
    monkeypatch.setattr(probe, "device_unusable_because", lambda: None)
    auto = [str(tmp_path) if arg in ("/m", "/r") else arg for arg in AUTO]
    shown = effective_settings(build_parser().parse_args([*auto, "--print-config"]), {})
    assert shown["stream-force-cut-seconds"] == FORCE_CUT_S
