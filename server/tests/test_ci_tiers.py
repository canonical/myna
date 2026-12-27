"""Which checks stand for the full matrix, and what the workflows of one run share."""

from __future__ import annotations

import re
from collections import Counter
from pathlib import Path
from typing import Any

import pytest
import yaml

pytestmark = pytest.mark.repo_tree

WORKFLOWS = Path(__file__).resolve().parents[2] / ".github" / "workflows"
WORKSHOP = Path(__file__).resolve().parents[2] / ".workshop"
REQUIRED = "ready-result"


def _workflow(name: str) -> dict[Any, Any]:
    loaded = yaml.safe_load((WORKFLOWS / name).read_text())
    assert isinstance(loaded, dict)
    return loaded


REPORT = "e2e-report.yml"


def _called() -> list[str]:
    """The workflows that make up the matrix; the report is not one of them, it gates nothing."""
    jobs = _workflow("ready.yml")["jobs"].values()
    return [
        Path(job["uses"]).name for job in jobs if "uses" in job and Path(job["uses"]).name != REPORT
    ]


def test_the_required_check_is_never_skipped_and_is_named_only_for_a_candidate() -> None:
    """GitHub takes a skipped check for a passed one."""
    ready = _workflow("ready.yml")["jobs"]
    result = ready[REQUIRED]
    assert result["if"] == "always()"
    callers = {name: job for name, job in ready.items() if "uses" in job and name != "report"}
    assert sorted(result["needs"]) == sorted(callers)
    assert "report" not in result["needs"]
    (candidate,) = {job["if"] for job in callers.values()}
    wanted = f"&& '{REQUIRED}' || 'not a candidate' }}}}"
    assert result["name"].endswith(wanted)
    assert candidate in result["name"]


def test_no_other_job_takes_the_required_name() -> None:
    for path in WORKFLOWS.glob("*.yml"):
        for job_id, job in _workflow(path.name)["jobs"].items():
            if path.name != "ready.yml":
                assert REQUIRED not in (job_id, job.get("name"))


def test_the_fast_tier_does_not_report_the_matrix_result() -> None:
    name = _workflow("e2e.yml")["jobs"]["e2e-result"]["name"]
    assert name.startswith("${{ github.event_name == 'pull_request' && !inputs.full &&")
    assert "'e2e-fast-result'" in name


def test_the_workflows_of_one_run_do_not_cancel_each_other() -> None:
    """github.workflow is the caller's name in each of them."""
    prefixes = [_workflow(name)["concurrency"]["group"].split("-")[0] for name in _called()]
    assert not [p for p in prefixes if p.startswith("$")]
    assert len(set(prefixes)) == len(prefixes)


def test_the_workflows_of_one_run_upload_under_different_names() -> None:
    names: Counter[str] = Counter()
    for workflow in _called():
        uploads = {
            step["with"]["name"]
            for job in _workflow(workflow)["jobs"].values()
            for step in job.get("steps", [])
            if step.get("uses", "").startswith("actions/upload-artifact@")
        }
        names.update(uploads)
    assert [name for name, count in names.items() if count > 1] == []


def test_everything_the_matrix_runs_also_runs_nightly_at_its_own_hour() -> None:
    hours: Counter[str] = Counter()
    for name in _called():
        on = _workflow(name)[True]
        assert "schedule" in on, f"{name} has no nightly"
        (entry,) = on["schedule"]
        _minute, hour, *days = entry["cron"].split()
        assert days == ["*", "*", "*"], f"{name} is not nightly"
        hours[hour] += 1
    assert [hour for hour, count in hours.items() if count > 1] == []


def test_the_nightly_deb_does_not_upload_to_the_edge_ppa() -> None:
    edge = _workflow("deb.yml")["jobs"]["edge"]["if"]
    assert "github.event_name != 'schedule'" in edge


def test_a_push_runs_only_on_main_and_landing_branches() -> None:
    for path in WORKFLOWS.glob("*.yml"):
        on = _workflow(path.name)[True]  # YAML 1.1 reads the key `on` as a boolean
        if isinstance(on, dict) and "push" in on:
            push = on["push"]
            assert push, path.name
            assert "branches" in push or "tags" in push, path.name
            assert set(push.get("branches", [])) <= {"main", "auto/land-*"}, path.name


def _bump_script() -> str:
    steps = _workflow("bump-core-desktop.yml")["jobs"]["bump"]["steps"]
    return "\n".join(step.get("run", "") for step in steps)


def test_a_dispatched_run_is_a_candidate() -> None:
    """A push made with GITHUB_TOKEN starts no run; a dispatch always does."""
    ready = _workflow("ready.yml")
    assert "workflow_dispatch" in ready[True]
    jobs = ready["jobs"]
    for name in ("e2e", "native", "spread", "deb"):
        assert "github.event_name != 'pull_request'" in jobs[name]["if"]
    assert "github.event_name != 'pull_request'" in jobs[REQUIRED]["name"]


def test_the_core_desktop_bump_lands_through_a_branch_the_matrix_ran_on() -> None:
    script = _bump_script()
    assert "bump-core-desktop" in script
    branches = set(re.findall(r"heads/(\S+?)(?:\s|\")", script))
    assert branches == {"auto/land-bump-core-desktop", "main"}
    assert "branch=auto/land-bump-core-desktop" in script
    for workflow in ("ci.yml", "snaps.yml", "ready.yml"):
        assert workflow in script
    assert script.index("ready.yml") < script.index("heads/main")


def test_the_core_desktop_bump_does_not_hide_a_failed_lock() -> None:
    steps = _workflow("bump-core-desktop.yml")["jobs"]["bump"]["steps"]
    for step in steps:
        assert "continue-on-error" not in step
    locks = [
        step["run"]
        for step in steps
        if "lock" in step.get("run", "") and "core-desktop-components.py" in step["run"]
    ]
    assert locks
    assert not [run for run in locks if "|| true" in run or "||:" in run]


def test_the_mutants_action_caps_the_memory_of_every_mutant() -> None:
    """One runaway mutant took 64 GB and a whole machine down."""
    actions = yaml.safe_load((WORKSHOP / "myna.yaml").read_text())["actions"]
    script = actions["mutants"]
    cap = re.search(r"^\s*ulimit -v \$\(\((\d+) \* 1024 \* 1024\)\)$", script, re.M)
    assert cap
    assert int(cap.group(1)) <= 16
    assert script.index("ulimit -v") < script.index("exec ")


def test_an_expired_core_desktop_pin_is_a_warning_except_on_the_bump() -> None:
    """Upstream replaces the pinned assets; that is no verdict on this tree."""
    steps = {s.get("id"): s for s in _workflow("e2e.yml")["jobs"]["core-desktop"]["steps"]}
    script = steps["image"]["run"]
    assert '"$rc" = 3' in script
    assert "auto/land-bump-core-desktop" in script
    assert steps["boot"]["if"] == "steps.image.outputs.expired != 'true'"


def test_the_core_desktop_bump_keeps_the_recipe() -> None:
    assert _bump_script().count("core-desktop-components.py lock --keep-recipe") == 2
