"""The install-time check that offers the amd-npu engine only where the NPU
stack works end to end, firmware included."""

from __future__ import annotations

import errno
import os

import pytest
from _amd_npu_fakes import FakeEngine, tokenizer

from myna.server import npu_probe

AVX512 = "flags\t\t: fpu sse2 avx2 avx512f avx512dq avx512bw avx512vl\n"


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


def _firmware(version=(1, 1, 2, 64), *, error=None):
    def query(path):
        if error is not None:
            raise OSError(error, os.strerror(error), str(path))
        return version

    return query


def test_a_bound_xdna2_npu_with_avx512_passes_the_device_checks(tmp_path):
    machine = _machine(tmp_path)
    found = npu_probe.device_unusable_because(machine, _firmware())
    assert found == (None, tmp_path / "dev/accel/accel0", "1.1.2.64")


@pytest.mark.parametrize(
    ("devices", "reason"),
    [
        ((), "no AMD XDNA2 NPU (PCI 1022:17f0)"),
        ((("1022", "1502", "accel0"),), "no AMD XDNA2 NPU (PCI 1022:17f0)"),
        (
            (("1022", "17f0", None),),
            "the NPU at 0000:c2:00.0 has no accel device: the amdxdna driver is not bound",
        ),
    ],
)
def test_a_machine_without_a_driven_xdna2_npu_says_why(tmp_path, devices, reason):
    machine = _machine(tmp_path, devices=devices)
    assert npu_probe.device_unusable_because(machine, _firmware())[0].startswith(reason)


def test_another_vendors_npu_beside_it_is_ignored(tmp_path):
    machine = _machine(tmp_path, devices=(("8086", "643e", "accel0"), ("1022", "17f0", "accel1")))
    reason, node, _ = npu_probe.device_unusable_because(machine, _firmware())
    assert reason is None and node.name == "accel1"


def test_a_cpu_without_avx512_is_refused(tmp_path):
    machine = _machine(tmp_path, flags="flags\t\t: fpu sse2 avx2\n")
    reason = npu_probe.device_unusable_because(machine, _firmware())[0]
    assert reason == "the CPU lacks AVX-512, which the AMD NPU libraries are built for"


def test_an_accel_node_the_snap_cannot_open_says_so(tmp_path):
    reason = npu_probe.device_unusable_because(_machine(tmp_path), _firmware(error=errno.EACCES))[0]
    assert reason.startswith(f"cannot query the NPU firmware on {tmp_path}/dev/accel/accel0:")
    assert "Permission denied" in reason


def test_without_sysfs_the_accel_nodes_are_tried(tmp_path):
    machine = _machine(tmp_path)
    machine = npu_probe.Machine(sys=tmp_path / "nosys", dev=machine.dev, cpuinfo=machine.cpuinfo)

    reason, node, firmware = npu_probe.device_unusable_because(machine, _firmware((1, 0, 0, 166)))

    assert reason is None and node.name == "accel0" and firmware == "1.0.0.166"
    nothing = npu_probe.Machine(
        sys=tmp_path / "nosys", dev=tmp_path / "nodev", cpuinfo=machine.cpuinfo
    )
    assert npu_probe.device_unusable_because(nothing, _firmware())[0] == "no /dev/accel device"


def _engine_factory(text, **kwargs):
    tok = tokenizer()
    engines = []

    def factory(runtime, model):
        engines.append(FakeEngine(tok.encode(text), **kwargs))
        return engines[-1]

    return factory, tok, engines


def test_the_known_answer_passes_on_a_working_npu(tmp_path):
    factory, tok, engines = _engine_factory(f" {npu_probe.KNOWN_ANSWER.capitalize()}.")
    reason = npu_probe.known_answer_unusable_because(
        tmp_path, tmp_path, engine_factory=factory, tokenizer=tok
    )
    assert reason is None
    assert engines[0].closed == 1


def test_garbage_from_old_firmware_fails_the_known_answer(tmp_path):
    """Krackan on firmware 1.0.0.63 answers every window with "!!!!" and no
    error: only the transcript gives it away."""
    factory, tok, _ = _engine_factory(" !!!!")
    reason = npu_probe.known_answer_unusable_because(
        tmp_path, tmp_path, engine_factory=factory, tokenizer=tok
    )
    assert reason == "the NPU transcribed a known clip as '!!!!' (100% WER)"


def test_one_wrong_word_is_within_tolerance(tmp_path):
    words = npu_probe.KNOWN_ANSWER.split()
    words[3] = "seen"
    factory, tok, _ = _engine_factory(" " + " ".join(words))
    assert (
        npu_probe.known_answer_unusable_because(
            tmp_path, tmp_path, engine_factory=factory, tokenizer=tok
        )
        is None
    )


def test_an_engine_that_cannot_start_says_why_with_the_memlock_limit(tmp_path, monkeypatch):
    from myna.testbed.amd_npu.engine import NpuError

    def broken(runtime, model):
        raise NpuError("hrx_buffer_allocate failed")

    monkeypatch.setattr(npu_probe, "_memlock_note", lambda: " (RLIMIT_MEMLOCK 8192 KiB)")
    reason = npu_probe.known_answer_unusable_because(
        tmp_path, tmp_path, engine_factory=broken, tokenizer=tokenizer()
    )
    assert reason == "the NPU engine failed: hrx_buffer_allocate failed (RLIMIT_MEMLOCK 8192 KiB)"


def test_an_engine_failing_mid_transcription_is_closed(tmp_path):
    factory, tok, engines = _engine_factory(" x", fail_on="step")
    reason = npu_probe.known_answer_unusable_because(
        tmp_path, tmp_path, engine_factory=factory, tokenizer=tok
    )
    assert reason == "the NPU engine failed: step failed"
    assert engines[0].closed == 1


def test_the_memlock_note_names_a_finite_limit_without_cap_ipc_lock(monkeypatch):
    monkeypatch.setattr(npu_probe.resource, "getrlimit", lambda _r: (8 << 20, 8 << 20))
    monkeypatch.setattr(npu_probe, "_has_cap_ipc_lock", lambda: False)
    assert npu_probe._memlock_note() == " (RLIMIT_MEMLOCK 8192 KiB without CAP_IPC_LOCK)"
    monkeypatch.setattr(npu_probe, "_has_cap_ipc_lock", lambda: True)
    assert npu_probe._memlock_note() == ""
    monkeypatch.setattr(npu_probe, "_has_cap_ipc_lock", lambda: False)
    unlimited = npu_probe.resource.RLIM_INFINITY
    monkeypatch.setattr(npu_probe.resource, "getrlimit", lambda _r: (unlimited, unlimited))
    assert npu_probe._memlock_note() == ""


def test_cap_ipc_lock_is_read_from_the_effective_set(tmp_path):
    status = tmp_path / "status"
    status.write_text("Name:\tpython3\nCapEff:\t0000000000004000\n")
    assert npu_probe._has_cap_ipc_lock(status) is True
    status.write_text("Name:\tpython3\nCapEff:\t0000000000000000\n")
    assert npu_probe._has_cap_ipc_lock(status) is False


def test_the_command_exits_by_the_verdict(tmp_path, monkeypatch, capsys):
    machine = _machine(tmp_path)
    monkeypatch.setattr(npu_probe, "MACHINE", machine)
    monkeypatch.setattr(npu_probe, "query_firmware", _firmware())
    calls = []

    def known(model, runtime):
        calls.append((model, runtime))
        return None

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

    monkeypatch.setattr(npu_probe, "query_firmware", _firmware(error=errno.ENOTTY))
    assert npu_probe.main(["--device-only"]) == 1
    assert capsys.readouterr().err.startswith("no usable AMD NPU: cannot query the NPU firmware")


def test_from_a_hook_the_installed_components_are_found(tmp_path, monkeypatch):
    """Hooks run the probe bare, without the engine's environment."""
    monkeypatch.setattr(npu_probe, "MACHINE", _machine(tmp_path))
    monkeypatch.setattr(npu_probe, "query_firmware", _firmware())
    monkeypatch.delenv("MODEL_DIR", raising=False)
    monkeypatch.delenv("AMD_NPU_RUNTIME", raising=False)
    components = tmp_path / "components"
    for name in ("amd-npu-runtime", "model-large-v3-turbo-npu"):
        (components / name).mkdir(parents=True)
    monkeypatch.setenv("SNAP_COMPONENTS", str(components))
    calls = []
    monkeypatch.setattr(
        npu_probe, "known_answer_unusable_because", lambda *dirs: calls.append(dirs)
    )

    assert npu_probe.main([]) == 0
    assert calls == [(components / "model-large-v3-turbo-npu", components / "amd-npu-runtime")]


def test_components_that_are_not_installed_fail_the_probe(tmp_path, monkeypatch, capsys):
    monkeypatch.setattr(npu_probe, "MACHINE", _machine(tmp_path))
    monkeypatch.setattr(npu_probe, "query_firmware", _firmware())
    monkeypatch.delenv("MODEL_DIR", raising=False)
    monkeypatch.delenv("AMD_NPU_RUNTIME", raising=False)
    monkeypatch.setenv("SNAP_COMPONENTS", str(tmp_path / "components"))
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
    monkeypatch.delenv("SNAP_COMPONENTS", raising=False)
    with pytest.raises(SystemExit):
        npu_probe.main(["--model", "/m"])
    assert "--npu-runtime" in capsys.readouterr().err


def test_the_firmware_query_speaks_the_amdxdna_ioctl(tmp_path, monkeypatch):
    seen = {}

    def ioctl(fd, request, arg):
        import ctypes

        seen["request"] = request
        param, size, address = npu_probe._GET_INFO.unpack(bytes(arg))
        seen["param"], seen["size"] = param, size
        (ctypes.c_uint32 * 4).from_address(address)[:] = [1, 1, 2, 64]
        return 0

    node = tmp_path / "accel0"
    node.write_text("")
    monkeypatch.setattr(npu_probe.fcntl, "ioctl", ioctl)

    assert npu_probe.query_firmware(node) == (1, 1, 2, 64)
    assert seen == {"request": 0xC0106447, "param": 8, "size": 16}
