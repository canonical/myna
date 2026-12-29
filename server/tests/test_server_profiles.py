"""Profiles, the config file and ``--device auto``: what ``myna-server`` runs
with when a flag does not say, identically under every packaging."""

from __future__ import annotations

from pathlib import Path

import pytest

from myna.server import config, hardware, profiles, snap_adapter
from myna.server.cli import build_parser, resolve_args


def resolved(*argv: str, environ: dict[str, str] | None = None):
    args = build_parser().parse_args(["--socket", "/x.sock", *argv])
    resolve_args(args, environ or {})
    return args


@pytest.mark.parametrize(
    ("model", "compute", "condition", "vad"),
    [
        ("tiny", "int8", True, False),
        ("/c/model-base", "float32", True, False),
        ("whisper-model-small", "float32", True, False),
        ("/c/model-large-v3", "float16", False, True),
        ("/c/model-large-v3-turbo", "float16", False, True),
        ("/somewhere/unmeasured", "default", True, False),
    ],
)
def test_whisper_policy_follows_the_model(model, compute, condition, vad):
    args = resolved("--model", model)

    assert (args.compute_type, args.batch_condition_on_previous_text, args.batch_vad_filter) == (
        compute,
        condition,
        vad,
    )


def test_whisper_on_cuda_defaults_to_float16_and_the_gpu_idle():
    args = resolved("--model", "tiny", "--device", "cuda")

    assert (args.compute_type, args.sleep_idle_seconds) == ("float16", 600.0)


def test_flags_beat_the_profile_including_an_explicit_zero():
    args = resolved(
        "--adapter",
        "parakeet",
        "--no-streaming",
        "--stream-partial-cadence-s",
        "0",
        "--sleep-idle-seconds",
        "0",
    )

    assert args.streaming is False
    assert args.stream_partial_cadence_s == 0
    assert args.sleep_idle_seconds == 0


def test_auto_compute_type_defers_to_the_model():
    assert resolved("--model", "tiny", "--compute-type", "auto").compute_type == "int8"
    assert resolved("--model", "tiny", "--compute-type", "float32").compute_type == "float32"


def test_chunked_families_get_their_measured_knobs():
    args = resolved("--adapter", "funasr")

    assert (args.streaming, args.stream_arm_s, args.stream_partial_cadence_s) == (True, 15.0, 0.5)
    assert args.funasr_textnorm == "withitn"
    assert resolved("--adapter", "parakeet").stream_partial_cadence_s == 0.5
    assert resolved("--adapter", "parakeet", "--device", "cuda").stream_partial_cadence_s == 0.5
    assert resolved("--adapter", "nemotron").streaming is True
    assert resolved("--adapter", "fake").sleep_idle_seconds == 0


def test_config_file_sits_between_flag_and_profile(tmp_path: Path):
    file = tmp_path / "myna" / "backends" / "w.toml"
    file.parent.mkdir(parents=True)
    file.write_text('streaming = true\nsleep-idle-seconds = 42\nmodel = "base"\n')
    environ = {"XDG_CONFIG_HOME": str(tmp_path)}

    args = resolved("--provider-id", "w", "--sleep-idle-seconds", "7", environ=environ)

    assert (args.streaming, args.sleep_idle_seconds, args.model) == (True, 7.0, "base")
    assert args.compute_type == "float32"


def test_default_config_path_is_named_by_the_adapter_without_a_provider_id(tmp_path: Path):
    file = tmp_path / "myna" / "backends" / "parakeet.toml"
    file.parent.mkdir(parents=True)
    file.write_text("streaming = false\n")

    args = resolved("--adapter", "parakeet", environ={"XDG_CONFIG_HOME": str(tmp_path)})

    assert args.streaming is False


def test_a_snap_never_looks_in_the_home_it_inherits(tmp_path: Path):
    # A snap's daemon takes its settings from modelctl; AppArmor denies even
    # a stat of the home its environment names (it was the bench's runner's).
    file = tmp_path / "myna" / "backends" / "parakeet.toml"
    file.parent.mkdir(parents=True)
    file.write_text("streaming = false\n")
    environ = {
        "XDG_CONFIG_HOME": str(tmp_path),
        snap_adapter.SNAP_ENV: f"{snap_adapter.MOUNT_ROOT}/myna-parakeet/x1",
    }

    args = resolved("--adapter", "parakeet", environ=environ)

    assert args.streaming is True


def test_explicit_config_path(tmp_path: Path):
    file = tmp_path / "c.toml"
    file.write_text("sleep-idle-seconds = 9\n")

    assert resolved("--config", str(file)).sleep_idle_seconds == 9


@pytest.mark.parametrize(
    "text", ["bogus = 1\n", "streaming = 'yes'\n", "sleep-idle-seconds = true\n", "= broken"]
)
def test_a_bad_config_names_itself_and_exits(tmp_path: Path, text: str):
    file = tmp_path / "c.toml"
    file.write_text(text)

    with pytest.raises(SystemExit, match="invalid config"):
        resolved("--config", str(file))


def test_a_missing_explicit_config_exits(tmp_path: Path):
    with pytest.raises(SystemExit, match="invalid config"):
        resolved("--config", str(tmp_path / "none.toml"))


def fake_select(npu=None, *, npu_reason=None, cuda_reason=None, adapter="whisper"):
    return hardware.select(
        profiles.profile(adapter),
        npu=npu,
        npu_check=lambda *_: npu_reason,
        cuda_check=lambda _v: cuda_reason,
    )


def test_auto_prefers_a_usable_npu_then_cuda_then_cpu():
    npu = (Path("/m"), Path("/r"))

    assert fake_select(npu) == "npu"
    assert fake_select(npu, npu_reason="no firmware") == "cuda"
    assert fake_select(npu, npu_reason="x", cuda_reason="no driver") == "cpu"
    assert fake_select(None) == "cuda"
    assert fake_select(None, cuda_reason="old driver") == "cpu"


def test_auto_never_picks_an_accelerator_a_family_does_not_run_on():
    assert fake_select(adapter="nemotron") == "cpu"


def test_auto_asks_each_family_for_its_own_cuda_version():
    seen = []
    hardware.select(profiles.profile("parakeet"), cuda_check=lambda v: seen.append(v) or "no")
    hardware.select(profiles.profile("whisper"), cuda_check=lambda v: seen.append(v) or "no")

    assert seen == [(13, 0), (12, 0)]


def test_device_auto_on_cuda_serves_a_cpu_copy_and_whisper_float16(monkeypatch):
    monkeypatch.setattr(hardware, "cuda_unusable", lambda _v: None)

    args = resolved("--model", "tiny", "--device", "auto")

    assert (args.device, args.also_cpu, args.compute_type) == ("cuda", True, "float16")


def test_device_auto_on_cpu_only_host(monkeypatch):
    monkeypatch.setattr(hardware, "cuda_unusable", lambda _v: "no driver")

    args = resolved("--model", "tiny", "--device", "auto")

    assert (args.device, args.also_cpu, args.compute_type) == ("cpu", False, "int8")


def test_device_auto_switches_whisper_to_the_npu_engine(monkeypatch):
    def select(profile, npu=None, **_):
        return hardware.NPU if npu else hardware.CPU

    monkeypatch.setattr(hardware, "select", select)
    args = resolved(
        "--model", "base", "--device", "auto", "--npu-model", "/n/m", "--npu-runtime", "/n/r"
    )

    assert (args.adapter, args.model, str(args.npu_runtime), args.streaming) == (
        "amd-npu",
        "/n/m",
        "/n/r",
        False,
    )


def test_probes_and_lifecycle_work_without_snap_variables(monkeypatch):
    from myna.server import cuda_probe, lifecycle, npu_probe

    for key in (snap_adapter.SNAP_ENV, snap_adapter.COMPONENTS_ENV, snap_adapter.NAME_ENV):
        monkeypatch.delenv(key, raising=False)
    monkeypatch.delenv("MODEL_DIR", raising=False)

    assert npu_probe._default("MODEL_DIR", "model-x") is None
    assert isinstance(lifecycle._cgroup_memory_limit_bytes(), int | None)
    assert (
        cuda_probe.unusable_because(12000, lambda _n: (_ for _ in ()).throw(OSError())) is not None
    )


def test_own_scope_walk_is_an_explicit_opt_in(monkeypatch, tmp_path: Path):
    from myna.server import lifecycle

    cgroup = tmp_path / "cgroup"
    (cgroup / "slice" / "scope").mkdir(parents=True)
    (cgroup / "slice" / "memory.max").write_text("1000\n")
    (cgroup / "slice" / "scope" / "memory.max").write_text("max\n")
    (tmp_path / "self").write_text("0::/slice/scope\n")
    real = lifecycle.Path

    def path(p):
        return real({"/proc/self/cgroup": tmp_path / "self", "/sys/fs/cgroup": cgroup}.get(p, p))

    monkeypatch.setattr(lifecycle, "Path", path)
    monkeypatch.delenv(snap_adapter.SNAP_ENV, raising=False)
    monkeypatch.delenv("MYNA_CGROUP_OWN_SCOPE_ONLY", raising=False)

    assert lifecycle._cgroup_memory_limit_bytes() == 1000
    assert lifecycle._cgroup_memory_limit_bytes(own_scope_only=True) is None
    monkeypatch.setenv("MYNA_CGROUP_OWN_SCOPE_ONLY", "1")
    assert lifecycle._cgroup_memory_limit_bytes() is None


def test_costs_name_models_by_component_or_id():
    from myna.server.costs import pair_cost

    assert pair_cost("whisper", "whisper-model-large-v3-turbo", "gpu") == pair_cost(
        "whisper", "whisper-large-v3-turbo", "gpu"
    )
    assert pair_cost("whisper", "whisper-model-large-v3-turbo", "gpu") is not None


def test_config_keys_all_map_to_parser_attributes():
    args = build_parser().parse_args(["--socket", "/x"])

    assert all(hasattr(args, attr) for attr, _ in config.KEYS.values())


def printed(*argv: str, environ: dict[str, str] | None = None) -> dict:
    import json

    from myna.server.cli import effective_settings

    args = build_parser().parse_args(["--print-config", *argv])
    return json.loads(json.dumps(effective_settings(args, environ or {})))


def test_print_config_lists_every_setting_the_family_runs_with(tmp_path):
    shown = printed("--adapter", "parakeet", "--provider-id", "myna-parakeet")

    assert shown["streaming"] is True
    assert shown["sleep-idle-seconds"] == 0.0
    assert shown["stream-silence-cut-seconds"] == 0.5
    assert set(shown) <= set(config.SHOWN)
    assert "model" not in shown


def test_print_config_prefers_the_file_over_the_profile(tmp_path):
    base = tmp_path / "myna" / "backends"
    base.mkdir(parents=True)
    (base / "myna-whisper.toml").write_text("sleep-idle-seconds = 45\n")
    environ = {"XDG_CONFIG_HOME": str(tmp_path)}

    shown = printed("--provider-id", "myna-whisper", environ=environ)

    assert shown["sleep-idle-seconds"] == 45
    assert shown["streaming"] is False
    assert shown["stream-cadence-seconds"] == 2.0


def test_print_config_needs_no_socket():
    assert build_parser().parse_args(["--print-config"]).socket is None


def test_a_gpu_keeps_an_idle_timer_and_the_cpu_and_npu_engines_do_not():
    assert resolved("--adapter", "parakeet", "--device", "cuda").sleep_idle_seconds == 300.0
    assert resolved("--adapter", "parakeet", "--device", "cpu").sleep_idle_seconds == 0
    assert resolved("--adapter", "fake").sleep_idle_seconds == 0
    assert resolved("--adapter", "amd-npu").sleep_idle_seconds == 0
