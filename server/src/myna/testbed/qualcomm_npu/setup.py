"""Make this laptop's NPU serve Parakeet:

    myna-qualcomm-npu-setup --library DIR --dsp-files DIR

``make install`` puts the command down on a Snapdragon X laptop. It copies the
two pieces Myna cannot ship into ``~/.local/share/myna/qualcomm-npu``:

- ``--library``: a directory with ``libcdsprpc.so`` (github.com/qualcomm/fastrpc);
- ``--dsp-files``: a directory with ``fastrpc_shell_unsigned_3`` and what came
  with it, from a driver package of the very firmware build the NPU runs. The
  firmware refuses any other, and holds a hash of each file it accepts, so
  only those are copied.

Then it converts the installed int8 model for the NPU, transcribes a known clip
there, and lets Myna's Parakeet take the NPU when it passes its checks. Run
again, it does only what is missing. Myna never downloads or ships Qualcomm's
files.
"""

from __future__ import annotations

import argparse
import contextlib
import hashlib
import lzma
import os
import platform
import re
import shutil
import struct
import subprocess
import sys
from collections.abc import Mapping, Sequence
from pathlib import Path

from myna.server import config, installed_models
from myna.server import qualcomm_npu_probe as probe

PROVIDER = "myna-parakeet"
MODEL = "model-parakeet-qualcomm-npu"
INT8_MODEL = "model-parakeet-int8"
FIRMWARE_ROOTS = (Path("/lib/firmware/updates"), Path("/lib/firmware"))
_ELF32_LITTLE = b"\x7fELF\x01\x01"
_PT_LOAD = 1


class SetupError(Exception):
    """What is missing, in words for the person running this."""


def firmware_image(
    machine: probe.Machine = probe.MACHINE, roots: Sequence[Path] = FIRMWARE_ROOTS
) -> bytes | None:
    """The CDSP's firmware file, or None where it cannot be read."""
    name = probe.cdsp_firmware(machine)
    if name is None:
        return None
    for root in (r / sub for r in roots for sub in (platform.release(), "")):
        try:
            if (root / name).is_file():
                return (root / name).read_bytes()
            if (packed := root / f"{name}.xz").is_file():
                return lzma.decompress(packed.read_bytes())
            if (packed := root / f"{name}.zst").is_file() and (zstd := shutil.which("zstd")):
                return subprocess.run(  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
                    [zstd, "-dc", str(packed)], check=True, capture_output=True
                ).stdout
        except (OSError, lzma.LZMAError, subprocess.CalledProcessError):
            return None
    return None


def accepted(file: bytes, firmware: bytes) -> bool:
    """Whether ``firmware`` holds the SHA-256 of every loadable segment of the
    DSP program or library ``file``: how it recognises its own build's."""
    if not file.startswith(_ELF32_LITTLE):
        return False
    try:
        (offset,), (size, count) = (
            struct.unpack_from("<I", file, 28),
            struct.unpack_from("<HH", file, 42),
        )
        headers = [struct.unpack_from("<5I", file, offset + k * size) for k in range(count)]
    except struct.error:
        return False
    segments = [
        file[start : start + length]
        for kind, start, _virtual, _physical, length in headers
        if kind == _PT_LOAD and length
    ]
    return bool(segments) and all(hashlib.sha256(s).digest() in firmware for s in segments)


def copy_dsp_files(source: Path, target: Path, firmware: bytes | None) -> list[str]:
    """Copy what the firmware accepts; the names copied."""
    files = sorted(p for p in source.iterdir() if p.is_file()) if source.is_dir() else []
    if not any(p.name == probe.SHELL for p in files):
        raise SetupError(f"{source} holds no {probe.SHELL}")
    if firmware is not None:
        files = [p for p in files if accepted(p.read_bytes(), firmware)]
        if not any(p.name == probe.SHELL for p in files):
            raise SetupError(
                f"{source / probe.SHELL} is from another firmware build than the NPU runs, "
                "which would refuse it: find the driver package of the same build"
            )
    _copy(files, target)
    return [p.name for p in files]


def copy_library(source: Path, target: Path) -> None:
    library = source / probe.RPC_LIBRARY
    if not library.is_file():
        raise SetupError(f"{source} holds no {probe.RPC_LIBRARY}")
    _copy(sorted(source.glob("libcdsprpc.so*")), target)


def _copy(files: Sequence[Path], target: Path) -> None:
    target.mkdir(parents=True, exist_ok=True)
    for file in files:
        shutil.copyfile(file, target / file.name)


def enable(path: Path, model: Path, runtime: Path) -> None:
    """Point the backend's settings at the NPU, keeping its other lines."""
    if path.is_symlink():
        raise SetupError(f"{path} is managed by the system configuration: set device there")
    settings = {"device": "auto", "npu-model": str(model), "npu-runtime": str(runtime)}
    ours = re.compile(rf"\s*({'|'.join(settings)})\s*=")
    lines = path.read_text(encoding="utf-8").splitlines() if path.is_file() else []
    kept = [line for line in lines if not ours.match(line)]
    quoted = [
        f'{key} = "{value}"'
        for key, raw in settings.items()
        for value in [raw.replace("\\", "\\\\").replace('"', '\\"')]
    ]
    path.parent.mkdir(parents=True, exist_ok=True)
    scratch = path.with_suffix(".toml.tmp")
    scratch.write_text("\n".join([*kept, *quoted]) + "\n", encoding="utf-8")
    scratch.replace(path)


def _say(text: str) -> None:
    print(text, flush=True)


def _check_device() -> None:
    reason = probe.device_unusable_because()
    if reason is None:
        return
    if "may not open" in reason:
        reason += (
            ". Reload the device rules `make install` put down with "
            "`sudo udevadm control --reload && sudo udevadm trigger`, or restart"
        )
    raise SetupError(reason)


def set_up(args: argparse.Namespace, environ: Mapping[str, str], home: Path) -> None:
    settings = config.default_path(environ, PROVIDER)
    if settings is None:
        raise SetupError("neither HOME nor XDG_CONFIG_HOME is set")
    _check_device()
    runtime, model = home / "qualcomm-npu", home / "models" / MODEL

    if args.library is not None:
        copy_library(args.library, runtime / "lib")
    elif not (runtime / "lib" / probe.RPC_LIBRARY).is_file():
        raise SetupError(f"--library names a directory with {probe.RPC_LIBRARY}")
    if args.dsp_files is not None:
        firmware = firmware_image()
        names = copy_dsp_files(args.dsp_files, runtime / "dsp", firmware)
        checked = "match the firmware" if firmware is not None else "could not be checked"
        _say(f"{len(names)} DSP files copied; they {checked}")
    elif not (runtime / "dsp" / probe.SHELL).is_file():
        raise SetupError(f"--dsp-files names a directory with {probe.SHELL}")

    int8 = args.int8_model or installed_models.resolve("parakeet", None, environ)
    if int8 is not None:
        int8 = Path(int8).resolve()
    # Read when a process starts, so for the ones started from here on.
    os.environ["LD_LIBRARY_PATH"] = str(runtime / "lib")
    # Where FastRPC finds the shell; the unit's WorkingDirectory is the same.
    with contextlib.chdir(runtime / "dsp"):
        _convert_and_check(args, int8, model, runtime)
    enable(settings, model, runtime)
    _say(f"the NPU works, and Parakeet uses it from its next start ({settings})")


def _convert_and_check(
    args: argparse.Namespace, int8: Path | None, model: Path, runtime: Path
) -> None:
    if args.convert_again and model.is_dir():
        shutil.rmtree(model)
    if not model.is_dir():
        if int8 is None:
            raise SetupError(f"no {INT8_MODEL}: run `myna-models install {INT8_MODEL}`")
        _say("converting the model for the NPU, about two minutes")
        from myna.testbed.qualcomm_npu.convert import convert

        convert(int8, model, runtime)
    _say("transcribing a known clip on the NPU")
    checked_npu = subprocess.run(  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
        [
            sys.executable,
            "-P",  # the working directory holds a driver package's files
            "-m",
            "myna.server.qualcomm_npu_probe",
            *("--model", str(model), "--npu-runtime", str(runtime)),
        ],
        check=False,
    )
    if checked_npu.returncode != 0:
        raise SetupError("the NPU did not pass its check, so Myna's settings are unchanged")


def main(argv: Sequence[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        prog="myna-qualcomm-npu-setup",
        description="Make this laptop's Qualcomm NPU serve Myna's Parakeet model.",
    )
    parser.add_argument("--library", type=Path, help="directory with libcdsprpc.so")
    parser.add_argument(
        "--dsp-files",
        type=Path,
        help=f"directory with {probe.SHELL}, of the firmware build the NPU runs",
    )
    parser.add_argument(
        "--int8-model", type=Path, help=f"the {INT8_MODEL} directory (default: the installed one)"
    )
    parser.add_argument("--convert-again", action="store_true", help="replace the converted model")
    try:
        # The directory the unit's LD_LIBRARY_PATH names.
        set_up(parser.parse_args(argv), os.environ, Path.home() / ".local" / "share" / "myna")
    except SetupError as exc:
        print(f"myna-qualcomm-npu-setup: {exc}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
