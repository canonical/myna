"""The check that offers the qualcomm-npu engine only where the NPU works end
to end, on a fake machine and a fake model."""

from __future__ import annotations

from pathlib import Path

import pytest

from myna.server import hardware
from myna.server import qualcomm_npu_probe as probe
from myna.testbed.qualcomm_npu.engine import NpuAbsent, NpuError


@pytest.fixture(autouse=True)
def own_state(tmp_path, monkeypatch):
    """A remembered NPU error would keep this user off the real NPU."""
    monkeypatch.setenv("XDG_STATE_HOME", str(tmp_path / "state"))


def _machine(tmp_path: Path, *, procs=(("adsp", "running"), ("cdsp", "running")), nodes=None):
    for k, (name, state) in enumerate(procs):
        proc = tmp_path / f"sys/class/remoteproc/remoteproc{k}"
        proc.mkdir(parents=True)
        (proc / "name").write_text(name + "\n")
        (proc / "state").write_text(state + "\n")
    for node in ("fastrpc-cdsp", "dma_heap/system") if nodes is None else nodes:
        path = tmp_path / "dev" / node
        path.parent.mkdir(parents=True, exist_ok=True)
        path.touch()
    (tmp_path / "boot_id").write_text("this-boot\n")
    return probe.Machine(sys=tmp_path / "sys", dev=tmp_path / "dev", boot_id=tmp_path / "boot_id")


def _files(tmp_path: Path) -> tuple[Path, Path]:
    model, runtime = tmp_path / "model", tmp_path / "runtime"
    model.mkdir()
    (runtime / "dsp").mkdir(parents=True)
    for name in probe.MODEL_FILES:
        (model / name).touch()
    (runtime / "dsp" / probe.SHELL).touch()
    return model, runtime


class _Model:
    def __init__(self, text: str = probe.KNOWN_ANSWER, error: Exception | None = None):
        self.text, self.error, self.closed = text, error, 0

    def transcribe(self, samples):
        assert len(samples) > 4 * 16_000
        if self.error is not None:
            raise self.error
        return [" " + word for word in self.text.split()], []

    def close(self):
        self.closed += 1


def test_a_running_cdsp_with_open_nodes_passes(tmp_path):
    assert probe.device_unusable_because(_machine(tmp_path)) is None


@pytest.mark.parametrize(
    ("procs", "nodes", "reason"),
    [
        ((("adsp", "running"),), None, "no Qualcomm compute DSP"),
        ((), None, "no Qualcomm compute DSP"),
        ((("cdsp", "crashed"),), None, "is crashed, not running"),
        ((("cdsp", "running"),), ("dma_heap/system",), "fastrpc-cdsp: the kernel has no driver"),
        ((("cdsp", "running"),), ("fastrpc-cdsp",), "system: the kernel has no driver"),
    ],
)
def test_an_unreachable_npu_says_why(tmp_path, procs, nodes, reason):
    assert reason in probe.device_unusable_because(_machine(tmp_path, procs=procs, nodes=nodes))


def test_a_node_this_user_may_not_open_is_refused(tmp_path, monkeypatch):
    monkeypatch.setattr(probe.os, "access", lambda path, _mode: "fastrpc" not in str(path))
    reason = probe.device_unusable_because(_machine(tmp_path))
    assert reason == f"this user may not open {tmp_path}/dev/fastrpc-cdsp"


@pytest.mark.parametrize("missing", [*probe.MODEL_FILES, f"../runtime/dsp/{probe.SHELL}"])
def test_a_missing_file_is_named(tmp_path, missing):
    model, runtime = _files(tmp_path)
    (model / missing).unlink()
    reason = probe.files_unusable_because(model, runtime, load=lambda _name: None)
    assert Path(missing).name in reason
    assert reason.endswith("is missing")


def test_an_rpc_library_off_the_path_names_the_variable(tmp_path):
    def load(name):
        raise OSError(f"{name}: cannot open shared object file")

    model, runtime = _files(tmp_path)
    reason = probe.files_unusable_because(model, runtime, load=load)
    assert f"is {runtime / 'lib'} on LD_LIBRARY_PATH?" in reason
    assert probe.files_unusable_because(model, runtime, load=lambda _name: None) is None


def test_the_known_answer_must_be_heard():
    assert probe.known_answer_wrong_because(_Model()) is None
    assert "'!!!!' (100% WER)" in probe.known_answer_wrong_because(_Model("!!!!"))


@pytest.fixture
def passing(tmp_path, monkeypatch):
    monkeypatch.setattr(probe, "MACHINE", _machine(tmp_path))
    monkeypatch.setattr(probe, "_load", lambda _name: None)
    return _files(tmp_path)


def test_every_check_in_turn_and_the_model_is_closed(passing):
    good, garbage, broken = _Model(), _Model("no"), _Model(error=NpuError("a run failed: 6001"))
    assert probe.unusable_because(*passing, model_factory=lambda *_: good) is None
    assert "WER" in probe.unusable_because(*passing, model_factory=lambda *_: garbage)
    reason = probe.unusable_because(*passing, model_factory=lambda *_: broken)
    assert "a run failed: 6001" in reason
    assert "Restart the computer" in reason
    assert [m.closed for m in (good, garbage, broken)] == [1, 1, 1]


def test_after_an_npu_error_no_process_opens_the_npu_until_the_next_boot(passing, tmp_path):
    def refuse(*_):
        raise NpuError("encoder did not load")

    first = probe.unusable_because(*passing, model_factory=refuse)
    assert "encoder did not load" in first

    opened = []
    again = probe.unusable_because(*passing, model_factory=lambda *a: opened.append(a))
    assert (again, opened) == (first, [])

    (tmp_path / "boot_id").write_text("next-boot\n")
    assert probe.unusable_because(*passing, model_factory=lambda *_: _Model()) is None


def test_a_missing_package_is_not_an_npu_error(passing):
    def absent(*_):
        raise NpuAbsent("onnxruntime-qnn is not installed")

    reason = probe.unusable_because(*passing, model_factory=absent)
    assert reason == "onnxruntime-qnn is not installed"
    assert probe.stopped_because() is None


@pytest.mark.parametrize("text", ["", "[]", "{}", '{"boot": "this-boot"}'])
def test_a_damaged_record_of_an_error_is_none(tmp_path, passing, text):
    probe._state_file().parent.mkdir(parents=True)
    probe._state_file().write_text(text)
    assert probe.stopped_because() is None


def test_a_failed_device_check_never_opens_the_npu(tmp_path, monkeypatch):
    monkeypatch.setattr(probe, "MACHINE", _machine(tmp_path, procs=()))
    opened = []
    probe.unusable_because(tmp_path, tmp_path, model_factory=lambda *a: opened.append(a))
    assert not opened


def test_the_command_exits_with_the_reason(tmp_path, monkeypatch, capsys):
    monkeypatch.setattr(probe, "MACHINE", _machine(tmp_path, procs=()))
    assert probe.main(["--device-only"]) == 1
    assert capsys.readouterr().err.startswith("no usable Qualcomm NPU: no Qualcomm compute DSP")
    assert probe.main(["--model", "/m", "--npu-runtime", "/r"]) == 1
    with pytest.raises(SystemExit):
        probe.main([])


def test_the_command_passes_a_good_machine(tmp_path, monkeypatch):
    monkeypatch.setattr(probe, "MACHINE", _machine(tmp_path))
    assert probe.main(["--device-only"]) == 0


def test_selection_carries_the_full_reason(monkeypatch):
    monkeypatch.setattr(probe, "unusable_because", lambda *_: "it is off")
    check = hardware.npu_check("qualcomm-npu")
    assert check(Path("/m"), Path("/r")) == "no usable Qualcomm NPU: it is off"
    monkeypatch.setattr(probe, "unusable_because", lambda *_: None)
    assert check(Path("/m"), Path("/r")) is None
    assert hardware.npu_check("amd-npu") is hardware.npu_unusable


def test_a_glance_never_opens_the_npu(tmp_path, monkeypatch):
    monkeypatch.setattr(probe, "MACHINE", _machine(tmp_path))
    monkeypatch.setattr(probe, "unusable_because", lambda *_: pytest.fail("opened the NPU"))
    model, runtime = _files(tmp_path)
    glance = hardware.npu_glance("qualcomm-npu")
    assert glance(model, runtime) is None
    assert glance(tmp_path / "none", runtime) == f"{tmp_path / 'none'} is not a directory"
    probe.remember_stop("it stopped")
    assert glance(model, runtime) == "it stopped"


def test_a_glance_at_the_amd_npu_is_its_device_check(tmp_path, monkeypatch):
    monkeypatch.setattr(hardware.npu_probe, "device_verdict", lambda: ("no driver", None))
    assert hardware.npu_glance("amd-npu")(tmp_path, tmp_path) == "no driver"
