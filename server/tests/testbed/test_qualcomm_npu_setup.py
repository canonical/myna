"""The setup command, on fake DSP files, a fake firmware and no NPU."""

from __future__ import annotations

import hashlib
import lzma
import struct
import sys
import tomllib
from pathlib import Path
from types import SimpleNamespace

import pytest

from myna.server import qualcomm_npu_probe as probe
from myna.testbed.qualcomm_npu import setup


@pytest.fixture(autouse=True)
def own_state(tmp_path, monkeypatch):
    """A remembered NPU error would keep this user off the real NPU."""
    monkeypatch.setenv("XDG_STATE_HOME", str(tmp_path / "state"))


def _elf(*segments: bytes, note: bytes = b"unhashed") -> bytes:
    """A 32-bit ELF with ``segments`` loadable and ``note`` not."""
    parts = [(1, s) for s in segments] + [(4, note)]
    start = 52 + 32 * len(parts)
    headers, body = b"", b""
    for kind, data in parts:
        headers += struct.pack("<8I", kind, start + len(body), 0, 0, len(data), len(data), 5, 4)
        body += data
    ident = b"\x7fELF\x01\x01\x01" + bytes(9)
    fixed = struct.pack("<HHIIIIIHHHHHH", 3, 164, 1, 0, 52, 0, 0, 52, 32, len(parts), 0, 0, 0)
    return ident + fixed + headers + body


def _firmware(*segments: bytes) -> bytes:
    return b"head" + b"".join(hashlib.sha256(s).digest() for s in segments) + b"tail"


SHELL, SKEL = (b"shell code", b"shell data"), (b"skel code",)
FIRMWARE = _firmware(*SHELL, *SKEL)


@pytest.fixture
def driver(tmp_path):
    source = tmp_path / "driver"
    source.mkdir()
    (source / probe.SHELL).write_bytes(_elf(*SHELL))
    (source / "libskel.so").write_bytes(_elf(*SKEL))
    (source / "stranger.so").write_bytes(_elf(b"another build"))
    (source / "readme.txt").write_text("not a program")
    (source / "libcdsprpc.so").write_text("lib")
    (source / "libcdsprpc.so.1").write_text("lib")
    return source


def test_only_every_segment_of_a_file_makes_it_the_firmwares():
    assert setup.accepted(_elf(*SHELL), FIRMWARE)
    assert not setup.accepted(_elf(SHELL[0], b"changed"), FIRMWARE)
    assert not setup.accepted(_elf(), FIRMWARE)
    assert not setup.accepted(b"text", FIRMWARE)
    assert not setup.accepted(_elf(*SHELL)[:60], FIRMWARE)


def test_only_what_the_firmware_accepts_is_copied(driver, tmp_path):
    names = setup.copy_dsp_files(driver, tmp_path / "dsp", FIRMWARE)
    assert names == [probe.SHELL, "libskel.so"]
    assert sorted(p.name for p in (tmp_path / "dsp").iterdir()) == names


def test_files_of_another_build_are_refused_before_anything_is_copied(driver, tmp_path):
    with pytest.raises(setup.SetupError, match="another firmware build"):
        setup.copy_dsp_files(driver, tmp_path / "dsp", _firmware(*SKEL))
    assert not (tmp_path / "dsp").exists()


@pytest.mark.parametrize("name", ["empty", "absent"])
def test_a_directory_without_the_shell_is_refused(tmp_path, name):
    (tmp_path / "empty").mkdir()
    with pytest.raises(setup.SetupError, match=f"holds no {probe.SHELL}"):
        setup.copy_dsp_files(tmp_path / name, tmp_path / "dsp", FIRMWARE)


def test_the_firmware_is_the_one_the_dsp_runs(tmp_path):
    proc = tmp_path / "sys/class/remoteproc/remoteproc1"
    proc.mkdir(parents=True)
    (proc / "name").write_text("cdsp\n")
    (proc / "firmware").write_text("qcom/x/cdsp.mbn\n")
    machine = probe.Machine(sys=tmp_path / "sys")
    updates, plain = tmp_path / "updates", tmp_path / "plain"
    assert setup.firmware_image(machine, (updates, plain)) is None
    (plain / "qcom/x").mkdir(parents=True)
    (plain / "qcom/x/cdsp.mbn.xz").write_bytes(lzma.compress(b"packed"))
    assert setup.firmware_image(machine, (updates, plain)) == b"packed"
    (updates / "qcom/x").mkdir(parents=True)
    (updates / "qcom/x/cdsp.mbn").write_bytes(b"first")
    assert setup.firmware_image(machine, (updates, plain)) == b"first"
    assert setup.firmware_image(probe.Machine(sys=tmp_path / "none"), (plain,)) is None


def test_enabling_keeps_the_other_settings(tmp_path):
    path = tmp_path / "backends/myna-parakeet.toml"
    setup.enable(path, tmp_path / 'a "model"', tmp_path / "runtime")
    path.write_text('# mine\nsleep-idle-seconds = 45\ndevice = "cpu"\n')
    setup.enable(path, tmp_path / 'a "model"', tmp_path / "runtime")
    assert path.read_text().startswith("# mine\n")
    assert tomllib.loads(path.read_text()) == {
        "sleep-idle-seconds": 45,
        "device": "auto",
        "npu-model": str(tmp_path / 'a "model"'),
        "npu-runtime": str(tmp_path / "runtime"),
    }


def test_a_managed_settings_file_is_left_alone(tmp_path):
    (tmp_path / "store.toml").write_text("")
    path = tmp_path / "myna-parakeet.toml"
    path.symlink_to(tmp_path / "store.toml")
    with pytest.raises(setup.SetupError, match="managed"):
        setup.enable(path, tmp_path, tmp_path)


@pytest.fixture
def laptop(tmp_path, monkeypatch):
    """A laptop whose NPU answers; what the command converted and ran."""
    seen = SimpleNamespace(converted=[], ran=[], where=[], code=0)

    def convert(int8, out, runtime):
        seen.converted.append((int8, runtime))
        seen.where.append(Path.cwd())
        out.mkdir(parents=True)

    def run(argv, check):
        seen.ran.append(argv)
        seen.where.append(Path.cwd())
        return SimpleNamespace(returncode=seen.code)

    monkeypatch.setenv("HOME", str(tmp_path / "home"))
    monkeypatch.setenv("XDG_CONFIG_HOME", str(tmp_path / "config"))
    monkeypatch.setenv("LD_LIBRARY_PATH", "")
    monkeypatch.setattr(probe, "device_unusable_because", lambda: None)
    monkeypatch.setattr(setup, "firmware_image", lambda: FIRMWARE)
    monkeypatch.setattr(setup.subprocess, "run", run)
    monkeypatch.setitem(
        sys.modules, "myna.testbed.qualcomm_npu.convert", SimpleNamespace(convert=convert)
    )
    seen.settings = tmp_path / "config/myna/backends/myna-parakeet.toml"
    seen.home = tmp_path / "home/.local/share/myna"
    return seen


def test_the_command_does_every_step_once(laptop, driver, tmp_path):
    first = ["--library", str(driver), "--dsp-files", str(driver), "--int8-model", str(tmp_path)]
    assert setup.main(first) == 0
    runtime = laptop.home / "qualcomm-npu"
    assert sorted(p.name for p in (runtime / "lib").iterdir()) == [
        "libcdsprpc.so",
        "libcdsprpc.so.1",
    ]
    assert laptop.converted == [(tmp_path, runtime)]
    assert setup.os.environ["LD_LIBRARY_PATH"] == str(runtime / "lib")
    settings = tomllib.loads(laptop.settings.read_text())
    assert settings["npu-model"] == str(laptop.home / "models" / setup.MODEL)

    assert setup.main([]) == 0
    assert len(laptop.converted) == 1
    assert setup.main(["--convert-again", "--int8-model", str(tmp_path)]) == 0
    assert len(laptop.converted) == 2


def test_the_npu_is_used_from_the_directory_fastrpc_finds_the_shell_in(
    laptop, driver, tmp_path, monkeypatch
):
    monkeypatch.chdir(tmp_path)
    (tmp_path / "int8").mkdir()
    argv = ["--library", str(driver), "--dsp-files", str(driver), "--int8-model", "int8"]
    assert setup.main(argv) == 0
    assert laptop.where == [laptop.home / "qualcomm-npu/dsp"] * 2
    assert laptop.converted[0][0] == tmp_path / "int8"
    assert Path.cwd() == tmp_path


def test_a_failed_check_leaves_the_settings_alone(laptop, driver, tmp_path, capsys):
    laptop.code = 1
    argv = ["--library", str(driver), "--dsp-files", str(driver), "--int8-model", str(tmp_path)]
    assert setup.main(argv) == 1
    assert "did not pass its check" in capsys.readouterr().err
    assert not laptop.settings.exists()


def test_what_is_missing_is_named(laptop, driver, monkeypatch, capsys):
    assert setup.main([]) == 1
    assert "--library names a directory" in capsys.readouterr().err
    assert setup.main(["--library", str(driver)]) == 1
    assert "--dsp-files names a directory" in capsys.readouterr().err
    assert setup.main(["--dsp-files", str(driver)]) == 1
    assert "myna-models install model-parakeet-int8" in capsys.readouterr().err
    monkeypatch.setattr(probe, "device_unusable_because", lambda: "this user may not open /dev/x")
    assert setup.main([]) == 1
    assert "udevadm trigger" in capsys.readouterr().err
