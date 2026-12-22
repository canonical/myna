"""The install-time check that offers the amd-npu engine only where the NPU
stack works end to end, firmware included."""

from __future__ import annotations

import errno
import fcntl
import os
import struct
import wave
from pathlib import Path

import numpy as np
import pytest
from _amd_npu_fakes import FakeEngine, fake_features, tokenizer

from myna.server import npu_probe, snap_adapter
from myna.testbed.amd_npu.decode import NO_TIMESTAMPS, SOT, Tokenizer
from myna.testbed.amd_npu.frontend import log_mel

AVX512 = "flags\t\t: fpu sse2 avx2 avx512f avx512dq avx512bw avx512vl\n"


@pytest.fixture(autouse=True)
def _features(monkeypatch):
    fake_features(monkeypatch)


def _machine(tmp_path, *, devices=(("1022", "17f0", "accel0"),), flags=AVX512):
    """A sysfs PCI tree, /dev/accel and /proc/cpuinfo under ``tmp_path``."""
    (tmp_path / "sys/bus/pci/devices").mkdir(parents=True)
    for k, (vendor, device, accel) in enumerate(devices):
        node = tmp_path / "sys/bus/pci/devices" / f"0000:c2:00.{k}"
        node.mkdir(parents=True)
        (node / "vendor").write_text(f"0x{vendor}\n")
        (node / "device").write_text(f"0x{device}\n")
        if accel:
            (node / "accel" / accel).mkdir(parents=True)
            (tmp_path / "dev/accel").mkdir(parents=True, exist_ok=True)
            (tmp_path / "dev/accel" / accel).write_text("")
    (tmp_path / "proc").mkdir()
    (tmp_path / "proc/cpuinfo").write_text(flags)
    return npu_probe.Machine(
        sys=tmp_path / "sys", dev=tmp_path / "dev", cpuinfo=tmp_path / "proc/cpuinfo"
    )


def _npu(version=(1, 1, 2, 64), *, cols=8, driver=(0, 6), error=None):
    def query(path):
        assert path.parent.name == "accel"
        assert path.name.startswith("accel")
        if error is not None:
            raise OSError(error, os.strerror(error), str(path))
        return npu_probe.NpuInfo(firmware=version, columns=cols, driver=driver)

    return query


def test_a_bound_xdna2_npu_with_avx512_passes_the_device_checks(tmp_path):
    machine = _machine(tmp_path)
    found = npu_probe.device_unusable_because(machine, _npu())
    assert found == (None, tmp_path / "dev/accel/accel0", "1.1.2.64")


@pytest.mark.parametrize(
    ("devices", "reason"),
    [
        ((), "no AMD XDNA2 NPU (PCI 1022:17f0)"),
        ((("1022", "1502", "accel0"),), "no AMD XDNA2 NPU (PCI 1022:17f0)"),
        (
            (("1022", "17f0", None),),
            "the NPU at 0000:c2:00.0 has no accel device: the amdxdna driver is not bound "
            "(it needs Linux 6.14 or newer)",
        ),
    ],
)
def test_a_machine_without_a_driven_xdna2_npu_says_why(tmp_path, devices, reason):
    machine = _machine(tmp_path, devices=devices)
    assert npu_probe.device_unusable_because(machine, _npu())[0] == reason


def test_another_vendors_npu_beside_it_is_ignored(tmp_path):
    machine = _machine(tmp_path, devices=(("8086", "643e", "accel0"), ("1022", "17f0", "accel1")))
    reason, node, _ = npu_probe.device_unusable_because(machine, _npu())
    assert reason is None
    assert node.name == "accel1"


def test_a_cpu_without_avx512_is_refused(tmp_path):
    machine = _machine(tmp_path, flags="flags\t\t: fpu sse2 avx2\n")
    reason = npu_probe.device_unusable_because(machine, _npu())[0]
    assert reason == "the CPU lacks AVX-512, which the AMD NPU libraries are built for"


@pytest.mark.parametrize(
    ("version", "accepted"),
    [
        ((1, 0, 0, 63), False),  # Krackan on Noble: garbage with no error
        ((1, 0, 0, 166), False),  # Strix Halo on Noble
        ((1, 1, 0, 0), True),
        ((1, 1, 2, 64), True),
        ((1, 2, 0, 0), True),
        ((2, 0, 0, 0), True),
        ((0, 9, 9, 9), False),
    ],
)
def test_the_npu_firmware_floor_is_flms(tmp_path, version, accepted):
    """`flm validate` accepts major > 1, or major 1 with minor >= 1; the patch
    and build are ignored."""
    reason, _, shown = npu_probe.device_unusable_because(_machine(tmp_path), _npu(version))
    assert shown == ".".join(map(str, version))
    if accepted:
        assert reason is None
    else:
        assert reason == (
            f"the NPU firmware {shown} is older than 1.1, which the AMD NPU libraries need "
            "(update linux-firmware; on Ubuntu 24.04 see LP: #2170403)"
        )


@pytest.mark.parametrize("cols", [0, 4, 5, 7])
def test_an_npu_with_fewer_than_eight_columns_is_refused(tmp_path, cols):
    reason = npu_probe.device_unusable_because(_machine(tmp_path), _npu(cols=cols))[0]
    assert reason == f"the NPU has {cols} columns, fewer than the 8 the AMD NPU libraries need"


@pytest.mark.parametrize(("driver", "accepted"), [((0, 5), False), ((0, 6), True), ((1, 0), True)])
def test_the_amdxdna_driver_must_be_0_6_or_newer(tmp_path, driver, accepted):
    reason = npu_probe.device_unusable_because(_machine(tmp_path), _npu(driver=driver))[0]
    if accepted:
        assert reason is None
    else:
        assert reason == f"the amdxdna driver {driver[0]}.{driver[1]} is older than 0.6"


def test_a_driver_that_cannot_say_its_version_is_refused(tmp_path):
    reason = npu_probe.device_unusable_because(_machine(tmp_path), _npu(driver=None))[0]
    assert (
        reason
        == "the amdxdna driver version is unknown, not the 0.6 or newer the AMD NPU libraries need"
    )


def test_every_npu_must_pass_not_just_the_first(tmp_path):
    machine = _machine(tmp_path, devices=(("1022", "17f0", "accel0"), ("1022", "17f0", "accel1")))

    def query(path):
        old = path.name == "accel1"
        return npu_probe.NpuInfo((1, 0, 0, 1) if old else (1, 1, 2, 64), 8, (0, 6))

    reason, node, _ = npu_probe.device_unusable_because(machine, query)
    assert "older than 1.1" in reason
    assert node.name == "accel1"


def test_the_checks_come_before_the_firmware_query_can_matter(tmp_path):
    """An XDNA1 NPU (1022:1502) is refused by its PCI id, never queried."""
    machine = _machine(tmp_path, devices=(("1022", "1502", "accel0"),))

    def never(path):
        raise AssertionError("queried an XDNA1 NPU")

    assert (
        npu_probe.device_unusable_because(machine, never)[0] == "no AMD XDNA2 NPU (PCI 1022:17f0)"
    )


def test_an_accel_node_the_snap_cannot_open_says_so(tmp_path):
    reason = npu_probe.device_unusable_because(_machine(tmp_path), _npu(error=errno.EACCES))[0]
    assert reason.startswith(f"cannot query the NPU on {tmp_path}/dev/accel/accel0:")
    assert "Permission denied" in reason


def test_without_sysfs_the_accel_nodes_are_tried(tmp_path):
    machine = _machine(tmp_path)
    machine = npu_probe.Machine(sys=tmp_path / "nosys", dev=machine.dev, cpuinfo=machine.cpuinfo)

    reason, node, firmware = npu_probe.device_unusable_because(machine, _npu((1, 1, 0, 0)))

    assert reason is None
    assert node.name == "accel0"
    assert firmware == "1.1.0.0"
    nothing = npu_probe.Machine(
        sys=tmp_path / "nosys", dev=tmp_path / "nodev", cpuinfo=machine.cpuinfo
    )
    assert npu_probe.device_unusable_because(nothing, _npu())[0] == "no /dev/accel device"


def _engine_factory(text, **kwargs):
    tok = tokenizer()
    engines = []

    def factory(runtime, model):
        assert (runtime, model) == (Path("/runtime"), Path("/model"))
        engines.append(FakeEngine(tok.encode(text), **kwargs))
        return engines[-1]

    return factory, tok, engines


def test_the_known_answer_passes_on_a_working_npu(tmp_path):
    """Greedy, in English: the engine leans to German and is only half sure."""
    factory, tok, engines = _engine_factory(
        f" {npu_probe.KNOWN_ANSWER.capitalize()}.", language=SOT + 3, confidence=0.5
    )
    reason = npu_probe.known_answer_unusable_because(
        Path("/model"), Path("/runtime"), engine_factory=factory, tokenizer=tok
    )
    assert reason is None
    assert engines[0].closed == 1
    (run,) = [seq for seq in engines[0].fed if NO_TIMESTAMPS in seq]
    assert run[:2] == [SOT, tok.language_token("en")], "English is forced"
    with wave.open(str(npu_probe._CLIP)) as clip:
        pcm = np.frombuffer(clip.readframes(clip.getnframes()), "<i2")
    assert (engines[0].encoded[0] == log_mel(pcm.astype(np.float32) / 32768)).all()


def test_the_known_answer_can_run_on_an_engine_it_leaves_open():
    """The server checks the engine it then serves on."""
    tok = tokenizer()
    engine = FakeEngine(tok.encode(f" {npu_probe.KNOWN_ANSWER}."))

    assert npu_probe.known_answer_wrong_because(engine, tok) is None
    assert engine.closed == 0
    garbage = FakeEngine(tok.encode(" !!!!"))
    assert npu_probe.known_answer_wrong_because(garbage, tok) == (
        "the NPU transcribed a known clip as '!!!!' (100% WER)"
    )


def test_an_engine_failing_on_the_known_answer_raises_for_its_owner():
    from myna.testbed.amd_npu.engine import NpuError

    tok = tokenizer()
    engine = FakeEngine(tok.encode(" x"), fail_on="encode")
    with pytest.raises(NpuError, match="encode failed"):
        npu_probe.known_answer_wrong_because(engine, tok)
    assert engine.closed == 0


def test_the_device_verdict_is_this_machines(tmp_path, monkeypatch):
    monkeypatch.setattr(npu_probe, "MACHINE", _machine(tmp_path))
    monkeypatch.setattr(npu_probe, "query_npu", _npu())
    assert npu_probe.device_verdict() == (None, "1.1.2.64")

    monkeypatch.setattr(npu_probe, "query_npu", _npu((1, 0, 0, 166)))
    reason, firmware = npu_probe.device_verdict()
    assert firmware == "1.0.0.166"
    assert reason.startswith("the NPU firmware 1.0.0.166 is older")


@pytest.mark.parametrize(
    ("firmware", "message"),
    [
        ("1.0.0.166", "no usable AMD NPU (firmware 1.0.0.166): why"),
        (None, "no usable AMD NPU: why"),
    ],
)
def test_the_reason_names_the_firmware_when_known(firmware, message):
    assert npu_probe.unusable_message("why", firmware) == message


def test_the_tokenizer_is_the_models(monkeypatch):
    loaded = []

    def from_file(path):
        loaded.append(path)
        raise OSError("stop here")

    monkeypatch.setattr(Tokenizer, "from_file", from_file)
    with pytest.raises(OSError, match="stop here"):
        npu_probe.known_answer_unusable_because(Path("/model"), Path("/runtime"))
    assert loaded == ["/model/tokenizer.json"]


def test_garbage_from_old_firmware_fails_the_known_answer(tmp_path):
    """Krackan on firmware 1.0.0.63 answers every window with "!!!!" and no
    error: only the transcript gives it away."""
    factory, tok, _ = _engine_factory(" !!!!")
    reason = npu_probe.known_answer_unusable_because(
        Path("/model"), Path("/runtime"), engine_factory=factory, tokenizer=tok
    )
    assert reason == "the NPU transcribed a known clip as '!!!!' (100% WER)"


def test_two_wrong_words_are_within_tolerance(tmp_path):
    words = npu_probe.KNOWN_ANSWER.split()
    words[3], words[5] = "seen", "lovers"
    factory, tok, _ = _engine_factory(" " + " ".join(words))
    assert (
        npu_probe.known_answer_unusable_because(
            Path("/model"), Path("/runtime"), engine_factory=factory, tokenizer=tok
        )
        is None
    )


def test_an_engine_that_cannot_start_says_why(monkeypatch):
    """HRX 2026.10.13 maps its buffers MAP_LOCKED only when it can, so a
    small memlock limit is no longer a reason to name."""
    import resource

    from myna.testbed.amd_npu.engine import NpuError

    def broken(runtime, model):
        raise NpuError("hrx_buffer_allocate failed")

    monkeypatch.setattr(resource, "getrlimit", lambda _r: (8 << 20, 8 << 20))
    reason = npu_probe.known_answer_unusable_because(
        Path("/model"), Path("/runtime"), engine_factory=broken, tokenizer=tokenizer()
    )
    assert reason == "the NPU engine failed: hrx_buffer_allocate failed"


def test_an_engine_failing_mid_transcription_is_closed(tmp_path):
    factory, tok, engines = _engine_factory(" x", fail_on="step")
    reason = npu_probe.known_answer_unusable_because(
        Path("/model"), Path("/runtime"), engine_factory=factory, tokenizer=tok
    )
    assert reason == "the NPU engine failed: step failed"
    assert engines[0].closed == 1


def test_the_command_exits_by_the_verdict(tmp_path, monkeypatch, capsys):
    machine = _machine(tmp_path)
    monkeypatch.setattr(npu_probe, "MACHINE", machine)
    monkeypatch.setattr(npu_probe, "query_npu", _npu())
    calls = []

    def known(model, runtime):
        calls.append((model, runtime))
        return

    monkeypatch.setattr(npu_probe, "known_answer_unusable_because", known)

    for name in ("m", "r", "env-m", "env-r"):
        (tmp_path / name).mkdir()
    assert npu_probe.main(["--model", f"{tmp_path}/m", "--npu-runtime", f"{tmp_path}/r"]) == 0
    assert calls == [(tmp_path / "m", tmp_path / "r")]
    assert npu_probe.main(["--device-only"]) == 0
    assert len(calls) == 1

    monkeypatch.setenv("MODEL_DIR", f"{tmp_path}/env-m")
    monkeypatch.setenv("AMD_NPU_RUNTIME", f"{tmp_path}/env-r")
    assert npu_probe.main([]) == 0
    assert calls[-1] == (tmp_path / "env-m", tmp_path / "env-r")

    monkeypatch.setattr(npu_probe, "known_answer_unusable_because", lambda *_: "wrong answer")
    assert npu_probe.main([]) == 1
    err = capsys.readouterr().err
    assert err == "no usable AMD NPU (firmware 1.1.2.64): wrong answer\n"

    monkeypatch.setattr(npu_probe, "query_npu", _npu(error=errno.ENOTTY))
    assert npu_probe.main(["--device-only"]) == 1
    assert capsys.readouterr().err.startswith("no usable AMD NPU: cannot query the NPU")


def test_from_a_hook_the_installed_components_are_found(tmp_path, monkeypatch):
    """Hooks run the probe bare, without the engine's environment."""
    monkeypatch.setattr(npu_probe, "MACHINE", _machine(tmp_path))
    monkeypatch.setattr(npu_probe, "query_npu", _npu())
    monkeypatch.delenv("MODEL_DIR", raising=False)
    monkeypatch.delenv("AMD_NPU_RUNTIME", raising=False)
    components = tmp_path / "components"
    for name in ("amd-npu-runtime", "model-large-v3-turbo-npu"):
        (components / name).mkdir(parents=True)
    monkeypatch.setenv(snap_adapter.COMPONENTS_ENV, str(components))
    calls = []
    monkeypatch.setattr(
        npu_probe, "known_answer_unusable_because", lambda *dirs: calls.append(dirs)
    )

    assert npu_probe.main([]) == 0
    assert calls == [(components / "model-large-v3-turbo-npu", components / "amd-npu-runtime")]


def test_components_that_are_not_installed_fail_the_probe(tmp_path, monkeypatch, capsys):
    monkeypatch.setattr(npu_probe, "MACHINE", _machine(tmp_path))
    monkeypatch.setattr(npu_probe, "query_npu", _npu())
    monkeypatch.delenv("MODEL_DIR", raising=False)
    monkeypatch.delenv("AMD_NPU_RUNTIME", raising=False)
    monkeypatch.setenv(snap_adapter.COMPONENTS_ENV, str(tmp_path / "components"))
    (tmp_path / "components/amd-npu-runtime").mkdir(parents=True)

    assert npu_probe.main([]) == 1
    err = capsys.readouterr().err
    assert err == (
        "no usable AMD NPU (firmware 1.1.2.64): the model component is not installed "
        f"({tmp_path}/components/model-large-v3-turbo-npu)\n"
    )


def test_outside_a_snap_the_command_needs_both_directories(monkeypatch, capsys):
    monkeypatch.delenv("MODEL_DIR", raising=False)
    monkeypatch.delenv("AMD_NPU_RUNTIME", raising=False)
    monkeypatch.delenv(snap_adapter.COMPONENTS_ENV, raising=False)
    with pytest.raises(SystemExit):
        npu_probe.main(["--model", "/m"])
    assert capsys.readouterr().err.endswith(
        "npu_probe: error: the known-answer check needs --model and --npu-runtime "
        "(or --device-only)\n"
    )


def test_help_says_what_the_probe_decides(capsys):
    with pytest.raises(SystemExit):
        npu_probe.main(["--help"])
    out = capsys.readouterr().out
    assert out.startswith("usage: npu_probe ")
    assert "Whether this machine can run the amd-npu engine:" in out
    assert snap_adapter.MODEL_TOOL not in out


def test_a_missing_runtime_component_is_named(tmp_path, monkeypatch, capsys):
    monkeypatch.setattr(npu_probe, "MACHINE", _machine(tmp_path))
    monkeypatch.setattr(npu_probe, "query_npu", _npu())
    (tmp_path / "model").mkdir()
    args = ["--model", f"{tmp_path}/model", "--npu-runtime", f"{tmp_path}/runtime"]
    assert npu_probe.main(args) == 1
    assert capsys.readouterr().err.endswith(
        f"the runtime component is not installed ({tmp_path}/runtime)\n"
    )


def test_the_npu_query_speaks_the_amdxdna_ioctls(tmp_path, monkeypatch):
    import ctypes

    seen = []

    def ioctl(fd, request, arg):
        assert os.readlink(f"/proc/self/fd/{fd}") == str(node)
        assert fcntl.fcntl(fd, fcntl.F_GETFL) & os.O_ACCMODE == os.O_RDWR
        assert fcntl.fcntl(fd, fcntl.F_GETFD) & fcntl.FD_CLOEXEC
        if request == 0xC0406400:  # DRM_IOCTL_VERSION
            assert len(arg) == 64
            arg[0:12] = struct.pack("=iii", 0, 6, 0)
            seen.append("version")
            return 0
        assert request == 0xC0106447
        param, size, address = npu_probe._GET_INFO.unpack(bytes(arg))
        seen.append((param, size))
        if param == 8:  # DRM_AMDXDNA_QUERY_FIRMWARE_VERSION
            (ctypes.c_uint32 * 4).from_address(address)[:] = [1, 1, 2, 64]
        else:  # DRM_AMDXDNA_QUERY_AIE_METADATA: col_size, then cols and rows
            (ctypes.c_uint16 * 2).from_address(address + 4)[:] = [8, 5]
        return 0

    node = tmp_path / "accel0"
    node.write_text("")
    monkeypatch.setattr(npu_probe.fcntl, "ioctl", ioctl)

    assert npu_probe.query_npu(node) == npu_probe.NpuInfo((1, 1, 2, 64), 8, (0, 6))
    assert seen == [(8, 16), (1, 64), "version"]


def test_a_driver_without_the_version_ioctl_is_reported_unknown(tmp_path, monkeypatch):
    def ioctl(fd, request, arg):
        if request == 0xC0406400:
            raise OSError(errno.ENOTTY, "no")
        return 0

    node = tmp_path / "accel0"
    node.write_text("")
    monkeypatch.setattr(npu_probe.fcntl, "ioctl", ioctl)
    assert npu_probe.query_npu(node).driver is None


@pytest.mark.parametrize(
    ("devices", "expected"),
    [((("1022", "17f0", "accel0"),), 0), ((("1022", "1502", "accel0"),), 1), ((), 1)],
    ids=["xdna2", "xdna1", "none"],
)
def test_present_asks_only_for_an_xdna2(tmp_path, monkeypatch, capsys, devices, expected) -> None:
    """The hooks keep `--auto` off a machine whose NPU failed, whatever the reason."""
    monkeypatch.setattr(npu_probe, "MACHINE", _machine(tmp_path, devices=devices, flags=""))
    assert npu_probe.main(["--present"]) == expected
    assert capsys.readouterr().err == ""
