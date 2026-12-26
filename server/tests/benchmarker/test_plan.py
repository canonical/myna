"""Deciding what to sweep, before anything is installed.

`plan` is the answer to "what is this run going to measure", and it has to be
answerable without root and without snapd - otherwise the only way to see the
matrix is to run it. Everything it needs is a property of the packed snap:
which engines it ships, which models each offers, which knobs each declares,
what its CLI app is called, and whether it has an emission-mode toggle at all.

Reading those out of the artefact is what leaves one way to name a target.
There used to be two - `dir:` for a source tree and `files:` for copied
artefacts - and only the first could be planned, so the config we ran here and
the config testers ran were different shapes with different failure modes.

Most of these tests hand `plan` that metadata directly rather than building a
squashfs for it: the extraction is covered on its own below, and everything
else here is about what `plan` does with the answer.

The other half is `configs:`, the axis that makes a shipped knob measurable.
Its rules are pinned here because getting them wrong is silent: a mode no entry
claims must still produce exactly one row, and a mode several entries claim must
produce one row each.
"""

from __future__ import annotations

import json
import shutil
import subprocess

import pytest
import yaml

from myna.benchmarker import _snap_target
from myna.benchmarker._plan import cmd_plan
from myna.benchmarker._snap_artifacts import (
    _engine_manifests,
    _snap_yaml_command,
    engine_blocked_here,
)
from myna.benchmarker._sweep_config import BATCH, load_config, parse_variants, variants_for
from myna.server import snap_adapter


@pytest.fixture
def snaps(tmp_path, monkeypatch):
    """Build packed artefacts on disk and stub what unsquashing them would say.

    Returns a `make(...)` that writes placeholder `.snap`/`.comp` files and
    registers the metadata for that snap, so a test states its axes in one place
    instead of assembling a filesystem the code only reads back.
    """
    metadata: dict[str, dict] = {}

    def make(
        snap="myna-whisper",
        *,
        version="0.1.0",
        components=("model-tiny", "model-base"),
        engines=(("cpu", ["tiny", "base"], {"compute-type": "auto"}),),
        cli=None,
        streaming=False,
        packed=True,
    ):
        if packed:
            packed_path = tmp_path / f"{snap}_{version}_amd64.snap"
            packed_path.write_bytes(b"")
            metadata[str(packed_path)] = {
                "engines": {
                    name: {
                        "models": list(models),
                        "configurations": dict(configurations),
                        # A GPU engine states it in engine.yaml; that is what
                        # lets a target be skipped before anything installs.
                        "devices": (
                            {"allof": [{"type": "gpu", "vendor-id": "0x10de"}]}
                            if "gpu" in name
                            else {}
                        ),
                    }
                    for name, models, configurations in engines
                },
                "cli": cli or f"{snap}.{snap.split('-', 1)[-1]}",
                "streaming": streaming,
            }
        for component in components:
            (tmp_path / f"{snap}+{component}.comp").write_bytes(b"")
        return tmp_path

    monkeypatch.setattr(_snap_target, "snap_metadata", lambda f: metadata.get(str(f), {}))
    return make


@pytest.fixture(autouse=True)
def machine(monkeypatch):
    """What hardware detection says, stubbed.

    `plan` prices the sweep for *this* machine, so it has to ask - and a test
    that asks the real one says something different on a laptop with a GPU in
    it. Defaults to no GPU; `machine.gpu("RTX 4090")` opts in.
    """
    from myna.benchmarker import machine as machine_module

    state = {"type": "machine", "hostname": "test-box", "gpu": None, "gpu_vram_gb": None}
    monkeypatch.setattr(machine_module, "collect", lambda: state)

    class Machine:
        @staticmethod
        def gpu(name="NVIDIA Test", vram_gb=24.0):
            state.update(gpu=name, gpu_vram_gb=vram_gb)

    return Machine


def target_files(snap="myna-whisper"):
    return [f"{snap}_*.snap", f"{snap}+*.comp"]


# ─── reading the packed snap ─────────────────────────────────────────────────


def write_snap_yaml(tmp_path, snap, apps):
    path = tmp_path / "snap.yaml"
    path.write_text(yaml.safe_dump({"name": snap, "apps": apps}), encoding="utf-8")
    return path


def test_a_cli_app_named_after_the_snap_is_invoked_bare(tmp_path, snaps):
    yml = write_snap_yaml(
        tmp_path, "myna-whisper", {"myna-whisper": {}, "server": {"daemon": "simple"}}
    )
    assert _snap_yaml_command(yml) == "myna-whisper"


def test_a_snap_with_no_apps_at_all_names_no_command(tmp_path, snaps):
    """The target then falls back to the snap name, which is what it did
    before any of this was read."""
    assert _snap_yaml_command(write_snap_yaml(tmp_path, "myna-whisper", {})) is None
    assert _snap_yaml_command(tmp_path / "absent.yaml") is None


def test_engine_manifests_report_each_engines_models_and_knobs(tmp_path, snaps):
    for name, models, configurations in (
        ("cpu", ["tiny", "base"], {"compute-type": "auto"}),
        ("nvidia-gpu", ["base", "small"], {"compute-type": "float16"}),
    ):
        engine_dir = tmp_path / "engines" / name
        engine_dir.mkdir(parents=True)
        (engine_dir / "engine.yaml").write_text(
            yaml.safe_dump(
                {
                    "name": name,
                    "model": {"default": models[0], "options": models},
                    "configurations": configurations,
                }
            ),
            encoding="utf-8",
        )
    options = _engine_manifests(tmp_path / "engines")
    assert options["cpu"]["models"] == ["tiny", "base"]
    assert options["nvidia-gpu"]["models"] == ["base", "small"]
    assert "compute-type" in options["nvidia-gpu"]["configurations"]


def test_a_snap_with_no_engines_directory_reports_none(tmp_path, snaps):
    assert _engine_manifests(tmp_path / "absent") == {}


# ─── configs: ────────────────────────────────────────────────────────────────


def test_a_config_entry_needs_a_label():
    with pytest.raises(SystemExit, match="needs a label"):
        parse_variants({"configs": [{"settings": {"a": "1"}}]}, "s")


def test_two_config_entries_may_not_share_a_label():
    """Labels become the row's identity, and the summary dedups by label - two
    rows called the same thing silently become one."""
    entries = [{"label": "x", "settings": {"a": "1"}}, {"label": "x", "settings": {"a": "2"}}]
    with pytest.raises(SystemExit, match="duplicate config label"):
        parse_variants({"configs": entries}, "s")


def test_a_config_entry_with_no_settings_is_not_a_row():
    with pytest.raises(SystemExit, match="need settings"):
        parse_variants({"configs": [{"label": "x"}]}, "s")


def test_an_unknown_mode_is_rejected():
    with pytest.raises(SystemExit, match="unknown mode"):
        parse_variants(
            {"configs": [{"label": "x", "modes": ["turbo"], "settings": {"a": "1"}}]}, "s"
        )


def test_streaming_may_not_be_smuggled_in_as_a_setting():
    """It is the mode axis. Setting it here would put the label and the snap's
    actual emission mode permanently out of step."""
    entry = {"label": "x", "modes": ["batch"], "settings": {"streaming": "true"}}
    with pytest.raises(SystemExit, match="is the mode axis"):
        parse_variants({"configs": [entry]}, "s")


def test_the_old_streaming_configs_spelling_is_refused_with_the_rewrite():
    with pytest.raises(SystemExit, match="replaced by 'configs'"):
        parse_variants({"streaming_configs": [{"label": "arm3s", "settings": {}}]}, "s")


# ─── load_config ─────────────────────────────────────────────────────────────


def write_config(path, **overrides):
    cfg = {
        "manifest": "corpus/manifest.json",
        "out": "results.jsonl",
        "targets": [{"snap": "myna-whisper", "files": target_files()}],
    }
    cfg.update(overrides)
    path.write_text(json.dumps(cfg), encoding="utf-8")
    return path


class PlanArgs:
    def __init__(self, config, only=None, out=None, budget=None, label_suffix="", manifest=None):
        self.config = str(config)
        self.manifest = manifest
        self.only = only
        self.out = out
        self.budget = budget
        self.label_suffix = label_suffix


def test_plan_names_the_overriding_manifest(tmp_path, snaps, capsys):
    snaps()
    config = write_config(tmp_path / "bench.yaml")
    cmd_plan(PlanArgs(config, manifest=str(tmp_path / "other" / "test.json")))
    assert "manifest=test.json" in capsys.readouterr().out


def test_an_explicit_root_moves_the_base_of_every_relative_path(tmp_path, snaps):
    (tmp_path / "conf").mkdir()
    snaps()
    config = write_config(tmp_path / "conf" / "bench.yaml", root="..")
    cfg = load_config(config, only=None, out_override=None, budget_override=None)
    assert cfg.root == tmp_path
    assert cfg.out == tmp_path / "results.jsonl"


def test_send_keywords_is_read_from_the_config_and_off_by_default(tmp_path, snaps):
    snaps()
    plain = write_config(tmp_path / "plain.yaml")
    cfg = load_config(plain, only=None, out_override=None, budget_override=None)
    assert cfg.send_keywords is False
    asked = write_config(tmp_path / "asked.yaml", send_keywords=True)
    cfg = load_config(asked, only=None, out_override=None, budget_override=None)
    assert cfg.send_keywords is True


def test_only_narrows_the_target_list(tmp_path, snaps):
    snaps()
    snaps(snap="myna-parakeet", components=())
    config = write_config(
        tmp_path / "bench.yaml",
        targets=[
            {"snap": "myna-whisper", "files": target_files()},
            {"snap": "myna-parakeet", "files": ["myna-parakeet_*.snap"]},
        ],
    )
    cfg = load_config(config, only=["myna-parakeet"], out_override=None, budget_override=None)
    assert [t["snap"] for t in cfg.targets] == ["myna-parakeet"]


# ─── cmd_plan ────────────────────────────────────────────────────────────────


def test_a_batch_only_snap_is_planned_without_streaming_rows(tmp_path, snaps, capsys):
    snaps(snap="myna-funasr", components=(), engines=(("cpu", ["sensevoice"], {}),))
    config = write_config(
        tmp_path / "bench.yaml",
        targets=[{"snap": "myna-funasr", "files": ["myna-funasr_*.snap"]}],
    )
    cmd_plan(PlanArgs(config))
    assert "streaming" not in capsys.readouterr().out


def test_the_models_allowlist_narrows_the_planned_rows(tmp_path, snaps, capsys):
    snaps()
    config = write_config(
        tmp_path / "bench.yaml",
        targets=[{"snap": "myna-whisper", "files": target_files(), "models": ["tiny"]}],
    )
    cmd_plan(PlanArgs(config))
    out = capsys.readouterr().out
    assert "/tiny/" in out
    assert "/base/" not in out


def test_an_unpacked_target_is_reported_and_the_rest_still_planned(tmp_path, snaps, capsys):
    """A plan that stops at the first unpacked snap hides every target after
    it, which is the half you needed to see."""
    snaps()
    config = write_config(
        tmp_path / "bench.yaml",
        targets=[
            {"snap": "myna-funasr", "files": ["myna-funasr_*.snap"]},
            {"snap": "myna-whisper", "files": target_files()},
        ],
    )

    cmd_plan(PlanArgs(config))  # not packed is a state of the tree, not a config error

    out = capsys.readouterr().out
    assert "SKIPPED" in out
    assert "pack it first" in out
    assert "myna-whisper/cpu/tiny/batch" in out


# ─── artefact-only targets ───────────────────────────────────────────────────


def make_packed_snap(tmp_path, snap="myna-whisper", engines=(("cpu", ["tiny"], {}),)):
    """A real squashfs carrying the three files a source tree is read for."""
    stage = tmp_path / "stage"
    (stage / "meta" / "hooks").mkdir(parents=True)
    (stage / "meta" / "snap.yaml").write_text(
        yaml.safe_dump(
            {
                "name": snap,
                "apps": {"whisper": {"command": "bin/whisper"}, "server": {"daemon": "simple"}},
            }
        ),
        encoding="utf-8",
    )
    (stage / "meta" / "hooks" / "install").write_text(
        f'{snap_adapter.MODEL_TOOL} set --package streaming="false"\n', encoding="utf-8"
    )
    for name, models, configurations in engines:
        engine_dir = stage / "engines" / name
        engine_dir.mkdir(parents=True)
        (engine_dir / "engine.yaml").write_text(
            yaml.safe_dump(
                {
                    "name": name,
                    "model": {"default": models[0], "options": models},
                    "configurations": configurations,
                }
            ),
            encoding="utf-8",
        )
    packed = tmp_path / f"{snap}_0.1.0_amd64.snap"
    subprocess.run(  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
        ["mksquashfs", str(stage), str(packed), "-noappend", "-quiet", "-no-progress"],  # noqa: S607 - trusted local argv; approval in lint-suppressions.toml
        check=True,
        capture_output=True,
    )
    return packed


@pytest.mark.skipif(
    shutil.which("mksquashfs") is None or shutil.which("unsquashfs") is None,
    reason="squashfs-tools not installed",
)
def test_a_target_given_as_artefacts_is_planned_from_the_snap_itself(tmp_path, capsys):
    """A tester's config lists files, not a source tree. Reading the .snap is
    what lets `plan` answer for it at all, rather than saying "unknown" and
    leaving a bad key to take a cell down hours in."""
    packed = make_packed_snap(tmp_path, engines=(("cpu", ["tiny", "base"], {}),))
    config = write_config(
        tmp_path / "bench.yaml",
        targets=[{"snap": "myna-whisper", "files": [packed.name]}],
    )
    cmd_plan(PlanArgs(config))
    out = capsys.readouterr().out
    assert "myna-whisper/cpu/tiny/batch" in out
    assert "myna-whisper/cpu/base/batch" in out
    # And the CLI app name, which the snap name is not.
    assert "cli=myna-whisper.whisper" in out


@pytest.mark.skipif(
    shutil.which("mksquashfs") is None or shutil.which("unsquashfs") is None,
    reason="squashfs-tools not installed",
)
def test_a_bad_key_in_an_artefact_only_target_fails_the_plan(tmp_path, capsys):
    packed = make_packed_snap(tmp_path, engines=(("cpu", ["tiny"], {"compute-type": "auto"}),))
    config = write_config(
        tmp_path / "bench.yaml",
        targets=[
            {
                "snap": "myna-whisper",
                "files": [packed.name],
                "configs": [{"label": "x", "settings": {"not-a-key": "1"}}],
            }
        ],
    )
    with pytest.raises(SystemExit):
        cmd_plan(PlanArgs(config))
    assert "not declared by engine 'cpu'" in capsys.readouterr().out


# ─── explicit values, explicit engines ───────────────────────────────────────


@pytest.mark.parametrize("value", ["auto", "default", "AUTO"])
def test_a_config_point_that_defers_the_choice_is_refused(value):
    """ "auto" is not a setting, it is a request for someone else to decide - and
    whisper's resolves per model, so one auto row is int8 on tiny and float32 on
    base under a single name. Both were measured that way."""
    with pytest.raises(SystemExit, match="defers the choice"):
        parse_variants(
            {"configs": [{"label": "auto", "settings": {"compute-type": value}}]}, "myna-whisper"
        )


def test_a_config_point_can_be_scoped_to_the_engines_it_makes_sense_on():
    variants = parse_variants(
        {
            "configs": [
                {
                    "label": "fp16",
                    "engines": ["nvidia-gpu"],
                    "settings": {"compute-type": "float16"},
                },
                {"label": "int8", "engines": ["cpu"], "settings": {"compute-type": "int8"}},
            ]
        },
        "myna-whisper",
    )
    assert [v.label for v in variants_for(variants, BATCH, "cpu")] == ["int8"]
    assert [v.label for v in variants_for(variants, BATCH, "nvidia-gpu")] == ["fp16"]


def test_a_key_missing_from_one_engine_is_fine_when_the_point_is_scoped_to_another(
    tmp_path, snaps, capsys
):
    snaps(
        engines=(
            ("cpu", ["tiny"], {"sleep-idle-seconds": "300"}),
            ("nvidia-gpu", ["tiny"], {"compute-type": "float16"}),
        ),
    )
    config = write_config(
        tmp_path / "bench.yaml",
        targets=[
            {
                "snap": "myna-whisper",
                "files": target_files(),
                "configs": [
                    {
                        "label": "fp16",
                        "engines": ["nvidia-gpu"],
                        "settings": {"compute-type": "float16"},
                    }
                ],
            }
        ],
    )
    cmd_plan(PlanArgs(config))
    out = capsys.readouterr().out
    assert "myna-whisper/nvidia-gpu/tiny/batch-fp16" in out
    assert "myna-whisper/cpu/tiny/batch" in out


def test_naming_an_engine_the_snap_does_not_ship_fails_the_plan(tmp_path, snaps, capsys):
    snaps()
    config = write_config(
        tmp_path / "bench.yaml",
        targets=[{"snap": "myna-whisper", "files": target_files(), "engines": ["nvidia-gpu"]}],
    )
    with pytest.raises(SystemExit):
        cmd_plan(PlanArgs(config))
    assert "this snap ships ['cpu']" in capsys.readouterr().out


def test_named_engines_are_all_counted_where_auto_selection_counts_only_the_widest(
    tmp_path, snaps, machine, capsys
):
    """One machine runs one auto-selection, so an unnamed target is quoted its
    largest engine; a target that names both actually measures both."""
    machine.gpu()
    engines = (("cpu", ["tiny"], {}), ("nvidia-gpu", ["tiny"], {}))
    snaps(engines=engines)
    auto = write_config(tmp_path / "auto.yaml", sweep_budget_seconds=3600)
    cmd_plan(PlanArgs(auto))
    assert "at most 1 will run here." in capsys.readouterr().out

    both = write_config(
        tmp_path / "both.yaml",
        sweep_budget_seconds=3600,
        targets=[
            {
                "snap": "myna-whisper",
                "files": target_files(),
                "engines": ["cpu", "nvidia-gpu"],
            }
        ],
    )
    cmd_plan(PlanArgs(both))
    assert "at most 2 will run here." in capsys.readouterr().out


# ─── what this machine can actually run ──────────────────────────────────────


def test_a_gpu_only_target_is_skipped_on_a_machine_with_no_gpu(tmp_path, snaps, capsys):
    """A GPU-only target used to need commenting out on a GPU-less machine:
    uncommented, it got installed - several GB of components - and only then
    reported broken."""
    snaps(snap="myna-funasr", components=(), engines=(("nvidia-gpu", ["streaming-multi"], {}),))
    config = write_config(
        tmp_path / "bench.yaml",
        targets=[{"snap": "myna-funasr", "files": ["myna-funasr_*.snap"]}],
    )
    cmd_plan(PlanArgs(config))
    out = capsys.readouterr().out
    assert "SKIPPED" in out
    assert "no engine it ships can run here" in out
    assert "at most 0 will run here." in out


def test_a_gpu_engine_is_not_counted_toward_a_cpu_only_machines_wall_clock(tmp_path, snaps, capsys):
    """whisper ships both. Quoting its GPU rows on a box with no GPU overstates
    the sweep someone is planning a day around."""
    snaps(
        engines=(
            ("cpu", ["tiny"], {}),
            ("nvidia-gpu", ["tiny", "base", "small"], {}),
        )
    )
    config = write_config(tmp_path / "bench.yaml", sweep_budget_seconds=3600)
    cmd_plan(PlanArgs(config))
    out = capsys.readouterr().out
    assert "needs a GPU; none detected here" in out
    assert "at most 1 will run here." in out


def test_only_an_allof_clause_is_a_requirement():
    """An anyof clause is one of several ways to qualify, so it never blocks -
    whisper's cpu engine lists its architectures that way."""
    gpu = {"allof": [{"type": "gpu", "vendor-id": "0x10de"}]}
    cpu = {"anyof": [{"type": "cpu", "architecture": "amd64"}]}
    assert engine_blocked_here(gpu, {"gpu": None}) == "needs a GPU; none detected here"
    assert engine_blocked_here(gpu, {"gpu": "NVIDIA Test"}) is None
    assert engine_blocked_here(cpu, {"gpu": None}) is None
    assert engine_blocked_here({}, {"gpu": None}) is None


def test_the_estimate_multiplies_by_each_targets_repeats(tmp_path, snaps, capsys):
    """The budget is per pass over the corpus, so N repeats is N budgets."""
    snaps()  # one cpu engine, two models, batch only
    config = write_config(tmp_path / "bench.yaml", sweep_budget_seconds=3600, repeats=3)
    cmd_plan(PlanArgs(config))
    out = capsys.readouterr().out
    assert "3 repeat(s)" in out
    assert "6.0 h" in out


def test_a_bad_schedule_in_the_config_is_refused(tmp_path, snaps):
    snaps()
    config = write_config(tmp_path / "bench.yaml", warmup_clips=-1)
    with pytest.raises(SystemExit, match="warmup_clips"):
        load_config(config, only=None, out_override=None, budget_override=None)


def test_a_bad_schedule_on_any_target_is_refused_before_the_sweep(tmp_path, snaps):
    """The run builds each target only when the sweep reaches it, so a bad
    second target would otherwise surface after the first had installed."""
    snaps()
    config = write_config(
        tmp_path / "bench.yaml",
        targets=[
            {"snap": "myna-parakeet", "files": target_files()},
            {"snap": "myna-whisper", "files": target_files(), "repeats": 0},
        ],
    )
    with pytest.raises(SystemExit, match="myna-whisper: repeats"):
        load_config(config, only=None, out_override=None, budget_override=None)


def test_the_estimate_counts_one_engine_per_target_not_all_of_them(tmp_path, snaps, capsys):
    """Exactly one engine runs. Summing them would quote a machine with an
    NVIDIA card double the sweep it is about to start."""
    snaps(
        engines=(("cpu", ["tiny"], {}), ("nvidia-gpu", ["tiny"], {})),
    )
    config = write_config(tmp_path / "bench.yaml", sweep_budget_seconds=3600)
    cmd_plan(PlanArgs(config))
    out = capsys.readouterr().out
    assert "2 row(s) across all engines" in out
    assert "at most 1 will run here" in out
    assert "1.0 h" in out


def test_every_engine_is_planned_and_the_choice_is_named_as_the_machines(tmp_path, snaps, capsys):
    """Which engine wins is hardware detection at run time, so the plan is a
    prediction over all of them rather than a guess at one."""
    snaps(
        engines=(("cpu", ["tiny"], {}), ("nvidia-gpu", ["tiny"], {})),
    )
    config = write_config(tmp_path / "bench.yaml")
    cmd_plan(PlanArgs(config))
    out = capsys.readouterr().out
    assert "myna-whisper/cpu/tiny/batch" in out
    assert "myna-whisper/nvidia-gpu/tiny/batch" in out
    assert "one engine is chosen on the machine" in out


# ─── the pace axis ───────────────────────────────────────────────────────────


def write_manifest(tmp_path, *durations):
    """A manifest whose clips last ``durations`` seconds; plan reads no audio."""
    clips = [
        {
            "id": f"clip-{i}",
            "path": f"audio/clip-{i}.wav",
            "text": "hello",
            "language": "en",
            "category": "quiet",
            "duration_seconds": seconds,
            "sample_rate_hz": 16_000,
            "channels": 1,
            "source": "test",
            "license": "CC0-1.0",
            "sha256": "0" * 64,
        }
        for i, seconds in enumerate(durations)
    ]
    path = tmp_path / "corpus" / "manifest.json"
    path.parent.mkdir(exist_ok=True)
    path.write_text(json.dumps({"schema_version": 1, "clips": clips}), encoding="utf-8")
    return path


def test_a_realtime_cell_is_priced_at_least_the_corpus_duration(tmp_path, snaps, capsys):
    snaps(streaming=True, engines=(("cpu", ["tiny"], {}),))
    write_manifest(tmp_path, 1200.0, 600.0, 1800.0)
    config = write_config(
        tmp_path / "bench.yaml",
        cold_clip="clip-0",  # held out of the warm pass, so 2400 s of audio
        sweep_budget_seconds=600,
        repeats=2,
        pace=["max", "realtime"],
    )
    cmd_plan(PlanArgs(config))
    out = capsys.readouterr().out
    assert "1 realtime cell(s) take at least 1.3 h" in out  # 2 x 2400 s
    # 3 cells x 2 x 600 s budget + 1 realtime cell x 2 x 2400 s of audio = 8400 s
    assert "2.3 h" in out


def test_a_realtime_cell_is_priced_from_the_clips_the_config_names(tmp_path, snaps, capsys):
    snaps(streaming=True, engines=(("cpu", ["tiny"], {}),))
    write_manifest(tmp_path, 1200.0, 600.0, 1800.0)
    config = write_config(tmp_path / "bench.yaml", clips=["clip-1", "clip-2"], pace=["realtime"])
    cmd_plan(PlanArgs(config))
    assert "take at least 0.7 h on their own: 2400s of audio" in capsys.readouterr().out


def test_a_realtime_plan_without_the_corpus_says_it_cannot_price_it(tmp_path, snaps, capsys):
    snaps(streaming=True, engines=(("cpu", ["tiny"], {}),))
    cmd_plan(PlanArgs(write_config(tmp_path / "bench.yaml", pace=["realtime"])))
    assert "corpus duration unknown" in capsys.readouterr().out


def test_a_bad_pace_on_any_target_is_refused_before_the_sweep(tmp_path, snaps):
    snaps()
    config = write_config(
        tmp_path / "bench.yaml",
        targets=[{"snap": "myna-whisper", "files": target_files(), "pace": ["slow"]}],
    )
    with pytest.raises(SystemExit, match="myna-whisper: unknown pace"):
        load_config(config, only=None, out_override=None, budget_override=None)
