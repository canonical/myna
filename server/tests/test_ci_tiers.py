"""Which checks stand for the full matrix, and what the workflows of one run share."""

from __future__ import annotations

from collections import Counter
from pathlib import Path
from typing import Any

import pytest
import yaml

pytestmark = pytest.mark.repo_tree

WORKFLOWS = Path(__file__).resolve().parents[2] / ".github" / "workflows"
REQUIRED = "ready-result"


def _workflow(name: str) -> dict[Any, Any]:
    loaded = yaml.safe_load((WORKFLOWS / name).read_text())
    assert isinstance(loaded, dict)
    return loaded


def _called() -> list[str]:
    jobs = _workflow("ready.yml")["jobs"].values()
    return [Path(job["uses"]).name for job in jobs if "uses" in job]


def test_the_required_check_is_never_skipped_and_is_named_only_for_a_candidate() -> None:
    """GitHub takes a skipped check for a passed one."""
    ready = _workflow("ready.yml")["jobs"]
    result = ready[REQUIRED]
    assert result["if"] == "always()"
    callers = {name: job for name, job in ready.items() if "uses" in job}
    assert sorted(result["needs"]) == sorted(callers)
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


def test_a_push_runs_only_on_main_and_landing_branches() -> None:
    for path in WORKFLOWS.glob("*.yml"):
        on = _workflow(path.name)[True]  # YAML 1.1 reads the key `on` as a boolean
        if isinstance(on, dict) and "push" in on:
            push = on["push"]
            assert push, path.name
            assert "branches" in push or "tags" in push, path.name
            assert set(push.get("branches", [])) <= {"main", "auto/land-*"}, path.name
