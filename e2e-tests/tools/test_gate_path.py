#!/usr/bin/python3 -I
"""The landing gate is one fan-in after the shards, and nothing cosmetic sits before it.

A job that needs a runner waits in the hosted pool's queue, so every job between the shards
and `ready-result` (or `targeted-result`) is a place a landing can hang for hours. A caller
job completes only when every job of the workflow it calls has, so a report job inside
e2e.yml would hold the gate. The report (e2e-report.yml) therefore runs beside the gate.
"""

import sys
from pathlib import Path

import yaml

REPORT = "./.github/workflows/e2e-report.yml"
WORKFLOWS = Path(__file__).resolve().parents[2] / ".github" / "workflows"


def load(name: str) -> dict:
    return yaml.safe_load((WORKFLOWS / name).read_text())


def needs_of(job: dict) -> list[str]:
    n = job.get("needs", [])
    return [n] if isinstance(n, str) else list(n)


def upstream(jobs: dict, start: str) -> set[str]:
    seen: set[str] = set()
    todo = [start]
    while todo:
        for n in needs_of(jobs[todo.pop()]):
            if n not in seen:
                seen.add(n)
                todo.append(n)
    return seen


def test_gates_do_not_wait_for_the_report():
    for workflow, gate in (
        ("ready.yml", "ready-result"),
        ("ready-targeted.yml", "targeted-result"),
    ):
        jobs = load(workflow)["jobs"]
        for name in upstream(jobs, gate):
            assert jobs[name].get("uses") != REPORT, f"{workflow}: {gate} waits for {name}"


def test_gating_callers_hand_the_report_to_themselves():
    for workflow in ("ready.yml", "ready-targeted.yml"):
        jobs = load(workflow)["jobs"]
        assert jobs["e2e"]["with"]["gated"] is True, workflow
        assert jobs["report"]["uses"] == REPORT, workflow
        assert needs_of(jobs["report"]) == ["e2e"], workflow


def test_e2e_runs_the_report_only_when_asked():
    jobs = load("e2e.yml")["jobs"]
    assert "!inputs.gated" in jobs["report"]["if"]
    assert "!inputs.gated" in jobs["e2e-result"]["if"]
    assert [n for n, j in jobs.items() if j.get("uses") == REPORT] == ["report"]
    for n, j in jobs.items():
        assert "report" not in needs_of(j), f"{n} waits for the report"


def test_the_report_holds_nothing_up():
    jobs = load("e2e-report.yml")["jobs"]
    assert set(jobs) == {"inconclusive", "gallery", "contact-sheet"}
    for n, j in jobs.items():
        assert needs_of(j) == [], n


def test_the_required_names_still_report():
    name = load("e2e.yml")["jobs"]["e2e-result"]["name"]
    assert "e2e-fast-result" in name
    assert "'e2e-result'" in name
    assert "ready-result" in load("ready.yml")["jobs"]["ready-result"]["name"]


def main() -> int:
    for name, test in sorted(globals().items()):
        if name.startswith("test_"):
            test()
            print(f"ok   {name}")
    return 0


if __name__ == "__main__":
    sys.dont_write_bytecode = True
    sys.exit(main())
