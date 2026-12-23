"""The effective server configuration each inference snap's launcher produces.

Every ``*-snap/engines/*/server`` launcher is run in a sandbox with a fake
``modelctl`` (state seeded from the real install hook and engine.yaml, as
snapd would leave it) and a fake server binary that records its argv. The argv
is resolved by the server's own resolver into the configuration the process
would run with, and compared with ``data/wrapper_effective_config.json``,
captured from the launchers before the profiles moved into the server. A
launcher or profile edit that changes what a snap runs fails here.
"""

from __future__ import annotations

import json
import os
import re
import shlex
import subprocess
from pathlib import Path
from typing import Any

import pytest
import yaml

from myna.server import cli

pytestmark = pytest.mark.repo_tree

REPO = Path(__file__).resolve().parents[2]
GOLDEN = Path(__file__).parent / "data" / "wrapper_effective_config.json"

SNAPS = {
    "whisper-snap": "myna-whisper",
    "parakeet-snap": "myna-parakeet",
    "funasr-snap": "myna-funasr",
    "nemotron-snap": "myna-nemotron",
    "indicconformer-snap": "myna-indicconformer",
}

OVERRIDES: dict[str, list[dict[str, str]]] = {
    "whisper-snap": [
        {},
        {"streaming": "true"},
        {"compute-type": "int8", "sleep-idle-seconds": "0"},
    ],
    "parakeet-snap": [
        {},
        {"streaming": "false"},
        {
            "stream-arm-seconds": "5",
            "stream-partial-cadence-seconds": "0",
            "stream-partial-tail-seconds": "3",
            "sleep-idle-seconds": "0",
        },
    ],
    "funasr-snap": [
        {},
        {"textnorm": "woitn", "streaming": "false", "stream-force-cut-seconds": "30"},
    ],
    "nemotron-snap": [{}, {"streaming": "false", "sleep-idle-seconds": "60"}],
    "indicconformer-snap": [{}, {"streaming": "false"}],
}

FAKE_MODELCTL = """#!/bin/bash
key="$2"
[ "$1" = get ] || exit 2
grep -m1 -- "^$key=" "$MYNA_FAKE_STATE" | cut -d= -f2- && exit 0
echo "Error: key \\"$key\\" is not found" >&2
exit 1
"""

FAKE_SERVER = """#!/bin/bash
printf '%s\\n' "$0" "$@" > "$MYNA_FAKE_ARGV"
"""


def _hook_defaults(snap_dir: Path) -> dict[str, str]:
    text = (snap_dir / "snap/hooks/install").read_text()
    pairs = re.findall(r'modelctl set --package ([\w.\-]+)="([^"]*)"', text)
    return {k: v for k, v in pairs if k not in ("ws.unix-socket",)}


def _engine_defaults(snap_dir: Path, engine: str) -> dict[str, str]:
    manifest = yaml.safe_load((snap_dir / "engines" / engine / "engine.yaml").read_text())
    return {
        k: str(v).lower() if isinstance(v, bool) else str(v)
        for k, v in (manifest.get("configurations") or {}).items()
    }


def _model_env(snap_dir: Path, model: str, components: Path) -> dict[str, str]:
    manifest = yaml.safe_load((snap_dir / "models" / model / "model.yaml").read_text())
    env = {}
    for line in manifest.get("environment") or []:
        key, _, value = line.partition("=")
        env[key] = value.replace("$SNAP_COMPONENTS", str(components))
    return env


def _scenarios() -> list[tuple[str, str, str, str, int]]:
    out = []
    for snap_dir in SNAPS:
        for engine_dir in sorted((REPO / snap_dir / "engines").iterdir()):
            manifest = yaml.safe_load((engine_dir / "engine.yaml").read_text())
            models = [manifest["model"]["default"], *manifest["model"].get("options", [])]
            for model in dict.fromkeys(models):
                for index in range(len(OVERRIDES[snap_dir])):
                    out.append(
                        (
                            snap_dir,
                            engine_dir.name,
                            model,
                            f"{snap_dir}/{engine_dir.name}/{model}/{index}",
                            index,
                        )
                    )
    return out


def _keys() -> list[str]:
    keys = []
    for snap_dir, engine, _model, key, _ in _scenarios():
        keys.append(key)
        if (snap_dir, engine) == ("parakeet-snap", "nvidia-gpu"):
            keys.append(f"{key}/int8")
    return keys


def run_launcher(
    tmp_path: Path,
    snap_dir: str,
    engine: str,
    model: str,
    overrides: dict[str, str],
    *,
    int8: bool,
    seeded: bool = True,
) -> list[str]:
    root = REPO / snap_dir
    snap = tmp_path / "snap"
    components = tmp_path / "components"
    (snap / "bin").mkdir(parents=True)
    components.mkdir()
    for name, body in (("myna-server", FAKE_SERVER), ("python3", FAKE_SERVER)):
        (snap / "bin" / name).write_text(body)
        (snap / "bin" / name).chmod(0o755)
    (tmp_path / "bin").mkdir()
    (tmp_path / "bin" / "modelctl").write_text(FAKE_MODELCTL)
    (tmp_path / "bin" / "modelctl").chmod(0o755)

    state = {"ws.unix-socket": "/run/test/myna.sock"}
    if seeded:
        state.update(_hook_defaults(root))
        state.update(_engine_defaults(root, engine))
    state.update(overrides)
    (tmp_path / "state").write_text("".join(f"{k}={v}\n" for k, v in state.items()))

    env = {
        "PATH": f"{tmp_path / 'bin'}:{os.environ['PATH']}",
        "SNAP": str(snap),
        "SNAP_COMPONENTS": str(components),
        "MYNA_FAKE_STATE": str(tmp_path / "state"),
        "MYNA_FAKE_ARGV": str(tmp_path / "argv"),
        **_model_env(root, model, components),
    }
    if int8:
        (components / "model-parakeet-int8").mkdir()
    if engine == "amd-npu":
        env["AMD_NPU_RUNTIME"] = str(components / "amd-npu-runtime")
    subprocess.run(  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
        [str(root / "engines" / engine / "server")], env=env, check=True
    )
    argv = (tmp_path / "argv").read_text().splitlines()[1:]
    return argv[2:] if argv[:2] == ["-m", "myna.server"] else argv


def effective(argv: list[str]) -> dict[str, Any]:
    """What the server would run with for ``argv``, in comparable form."""
    args = cli.build_parser().parse_args(["--socket", "/x.sock", *argv])
    resolve = getattr(cli, "resolve_args", None)
    if resolve is not None:
        resolve(args, {})
    adapter = args.adapter
    cadence_default = {"parakeet": 0.5, "indicconformer": 2.0, "funasr": 0.5}.get(adapter)

    def knob(name: str, default: float | None) -> float | None:
        value = getattr(args, name, None)
        return default if value is None else value

    def base(p: str | Path | None) -> str | None:
        return Path(p).name if p else None

    chunked = adapter in ("parakeet", "indicconformer", "funasr")
    whisper = adapter == "whisper"
    return {
        "adapter": adapter,
        "model": base(args.model),
        "device": args.device or "cpu",
        "compute_type": (getattr(args, "compute_type", None) or "default") if whisper else None,
        "streaming": bool(args.streaming),
        "idle_seconds": args.sleep_idle_seconds or 0.0,
        "idle_action": args.idle_action,
        "share_provider": args.share_provider,
        "restart_if_late_device": str(args.restart_if_late_device or ""),
        "also_cpu": args.also_cpu,
        "cpu_model": base(args.cpu_model),
        "npu_runtime": base(args.npu_runtime),
        "batch_condition_on_previous_text": args.batch_condition_on_previous_text is not False
        if whisper
        else None,
        "batch_vad_filter": bool(args.batch_vad_filter) if whisper else None,
        "stream_arm_s": knob("stream_arm_s", 15.0) if chunked else None,
        "stream_silence_cut_s": knob("stream_silence_cut_s", 0.5) if chunked else None,
        "stream_force_cut_s": knob("stream_force_cut_s", 60.0) if chunked else None,
        "stream_partial_cadence_s": knob("stream_partial_cadence_s", cadence_default)
        if chunked
        else None,
        "stream_partial_tail_s": knob("stream_partial_tail_s", 0.0)
        if adapter == "parakeet"
        else None,
        "funasr_textnorm": args.funasr_textnorm if adapter == "funasr" else None,
    }


def _all() -> dict[str, dict[str, Any]]:
    import tempfile

    results: dict[str, dict[str, Any]] = {}
    for key in _keys():
        snap_dir, engine, model, index = key.split("/")[:4]
        with tempfile.TemporaryDirectory(dir=os.environ.get("TMPDIR")) as tmp:
            argv = run_launcher(
                Path(tmp),
                snap_dir,
                engine,
                model,
                OVERRIDES[snap_dir][int(index)],
                int8=key.endswith("/int8"),
            )
        results[key] = effective(argv)
    return results


@pytest.mark.parametrize("key", _keys())
def test_launcher_effective_config_is_unchanged(key: str, tmp_path: Path) -> None:
    golden = json.loads(GOLDEN.read_text())
    snap_dir, engine, model, index = key.split("/")[:4]
    int8 = key.endswith("/int8")
    argv = run_launcher(
        tmp_path, snap_dir, engine, model, OVERRIDES[snap_dir][int(index)], int8=int8
    )
    assert effective(argv) == golden[key], shlex.join(argv)


@pytest.mark.parametrize("key", [k for k in _keys() if k.split("/")[3] == "0"])
def test_profiles_alone_give_what_modelctl_defaults_give(key: str, tmp_path: Path) -> None:
    """A launcher whose modelctl holds nothing but the socket runs the server
    with the same configuration as one holding the hook's and engine's seeded
    defaults, so the declared defaults cannot drift from the profiles."""
    golden = json.loads(GOLDEN.read_text())
    snap_dir, engine, model = key.split("/")[:3]
    argv = run_launcher(
        tmp_path, snap_dir, engine, model, {}, int8=key.endswith("/int8"), seeded=False
    )

    assert effective(argv) == golden[key], shlex.join(argv)


if __name__ == "__main__":
    GOLDEN.write_text(json.dumps(_all(), indent=1, sort_keys=True) + "\n")
