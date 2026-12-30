"""``tests/testflinger/submit.sh``: which lab machine takes a job, and when it moves on.

The script is driven with a stand-in ``testflinger-cli`` that replays one scripted
answer per call, so these cover the decisions (skip, wait, cancel, fall back,
never hang), not the lab. Waits are shrunk to fractions of a second.
"""

from __future__ import annotations

import json
import os
import shutil
import signal
import subprocess
import time
from pathlib import Path

import pytest

pytestmark = pytest.mark.repo_tree

REPO = Path(__file__).resolve().parents[2]

if shutil.which("jq") is None:
    pytest.skip("jq is needed by submit.sh", allow_module_level=True)

# Every call takes the next scripted answer for "<command>:<queue or job>" and
# repeats the last one when the script runs out; an unscripted call fails loudly.
FAKE_CLI = r"""#!/usr/bin/env python3
import json, os, sys, time
from pathlib import Path

root = Path(os.environ["FAKE_TF"])
args = sys.argv[1:]
cmd = args[0]
if cmd == "submit":
    text = Path(args[-1]).read_text()
    (root / "submitted.yaml").write_text(text)
    target = next(l.split(":")[1].strip() for l in text.splitlines() if l.startswith("job_queue"))
elif cmd == "artifacts":
    target = args[-1]
else:
    target = next(a for a in args[1:] if not a.startswith("-"))
key = f"{cmd}:{target}"
with (root / "calls.log").open("a") as log:
    log.write(key + "\n")
script = json.loads((root / "script.json").read_text())
if key not in script:
    print(f"unscripted call {key}", file=sys.stderr)
    sys.exit(99)
counter = root / ("n-" + key.replace("/", "_"))
n = int(counter.read_text()) if counter.exists() else 0
counter.write_text(str(n + 1))
answers = script[key]
answer = answers[min(n, len(answers) - 1)]
if isinstance(answer, str):
    answer = {"out": answer}
if answer.get("hang"):
    print(answer.get("out", ""), flush=True)
    time.sleep(600)
if cmd == "artifacts":
    import io, tarfile
    dest = Path(args[args.index("--filename") + 1])
    with tarfile.open(dest, "w:gz") as tar:
        data = answer.get("machine", "papat").encode()
        info = tarfile.TarInfo("artifacts/machine")
        info.size = len(data)
        tar.addfile(info, io.BytesIO(data))
else:
    print(answer.get("out", ""))
sys.exit(answer.get("rc", 0))
"""

# Polls are quick; the limits are ones a loaded runner never reaches, and a
# test that is about a limit sets its own.
FAST = {
    "POLL_SECS": "0.1",
    "WATCH_SECS": "0.1",
    "POLL_GRACE_SECS": "0.2",
    "BUSY_WAIT_SECS": "60",
    "TOTAL_LIMIT_SECS": "60",
    "WAIT_LIMIT_SECS": "60",
    "NOAGENT_SECS": "0",
    "CANCEL_TRIES": "1",
    "CANCEL_SECS": "0.1",
}
RUN_LIMIT = float(os.environ.get("SUBMIT_TEST_LIMIT", "90"))
# Less than any of the limits above, so none of them was waited out.
AT_ONCE = 40
PAPAT = "202204-30166"
KOPTER = "202204-30167"


def queue(name: str, *states: str, running: bool = False) -> str:
    return json.dumps(
        {
            "queue": name,
            "agents": [{"name": f"a{i}", "status": s} for i, s in enumerate(states)],
            "jobs_running": [{"job_id": "other", "created_at": "2026-12-15"}] if running else [],
            "jobs_waiting": [],
            "jobs_completed": [],
        }
    )


class Lab:
    def __init__(self, tmp: Path) -> None:
        self.root = tmp / "lab"
        self.tree = tmp / "tree"
        self.here = self.tree / "tests/testflinger"
        self.here.mkdir(parents=True)
        for name in ("submit.sh", "job.yaml"):
            shutil.copy(REPO / "tests/testflinger" / name, self.here / name)
        subprocess.run(["git", "init", "-q", str(self.tree)], check=True)  # noqa: S603, S607 - trusted local argv; approval in lint-suppressions.toml
        subprocess.run(  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
            [  # noqa: S607 - trusted local argv; approval in lint-suppressions.toml
                "git",
                "-C",
                str(self.tree),
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "x",
            ],
            check=True,
        )
        self.root.mkdir()
        cli = tmp / "bin/testflinger-cli"
        cli.parent.mkdir()
        cli.write_text(FAKE_CLI)
        cli.chmod(0o755)
        self.bin = cli.parent
        self.script: dict[str, list] = {}

    def job(
        self,
        queue_name: str,
        job: str,
        *statuses: str,
        results: dict | None = None,
        poll: dict | str = "",
        machine: str = "papat",
    ) -> None:
        """A job on a queue: its states, then what poll and results say."""
        self.script[f"submit:{queue_name}"] = [job]
        self.script[f"status:{job}"] = list(statuses)
        self.script[f"poll:{job}"] = [poll]
        self.script[f"results:{job}"] = [json.dumps(results or {"test_status": 0})]
        self.script[f"artifacts:{job}"] = [{"machine": machine}]
        self.script[f"cancel:{job}"] = [""]

    def queue(self, name: str, *states: str, running: bool = False) -> None:
        self.script[f"queue-status:{name}"] = [queue(name, *states, running=running)]

    def start(self, queues: str, suite: str = "accuracy", **env: str) -> subprocess.Popen[str]:
        (self.root / "script.json").write_text(json.dumps(self.script))
        return subprocess.Popen(  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
            ["bash", str(self.here / "submit.sh"), queues, suite],  # noqa: S607 - trusted local argv; approval in lint-suppressions.toml
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
            start_new_session=True,
            env={
                **os.environ,
                "PATH": f"{self.bin}:{os.environ['PATH']}",
                "FAKE_TF": str(self.root),
                "GITHUB_STEP_SUMMARY": str(self.root / "summary"),
                **FAST,
                **env,
            },
        )

    def run(self, queues: str, **env: str) -> tuple[int, str, float]:
        began = time.monotonic()
        proc = self.start(queues, **env)
        try:
            out, _ = proc.communicate(timeout=RUN_LIMIT)
        except subprocess.TimeoutExpired:
            os.killpg(proc.pid, signal.SIGKILL)
            pytest.fail("submit.sh did not finish: it hangs or waits far too long")
        return proc.returncode, out, time.monotonic() - began

    def calls(self) -> list[str]:
        path = self.root / "calls.log"
        return path.read_text().split() if path.exists() else []

    def summary(self) -> str:
        path = self.root / "summary"
        return path.read_text() if path.exists() else ""


@pytest.fixture
def lab(tmp_path: Path) -> Lab:
    return Lab(tmp_path)


def test_a_reserved_first_queue_is_skipped_at_once(lab: Lab) -> None:
    lab.queue(PAPAT, "reserve")
    lab.queue(KOPTER, "waiting")
    lab.job(KOPTER, "job-k", "running", "complete", machine="kopter")
    rc, out, took = lab.run(f"{PAPAT},{KOPTER}")
    assert rc == 0, out
    assert f"submit:{PAPAT}" not in lab.calls()
    assert "cancel:job-k" not in lab.calls()
    assert took < AT_ONCE
    assert "ran on kopter" in lab.summary()
    assert f"{PAPAT}: no agent can take a job (a0=reserve)" in lab.summary()


def test_an_offline_agent_is_skipped_like_a_reserved_one(lab: Lab) -> None:
    lab.queue(PAPAT, "offline", "maintenance")
    lab.queue(KOPTER, "waiting")
    lab.job(KOPTER, "job-k", "complete")
    rc, out, _ = lab.run(f"{PAPAT},{KOPTER}")
    assert rc == 0, out
    assert f"submit:{PAPAT}" not in lab.calls()


def test_a_busy_queue_that_frees_up_in_time_keeps_the_job(lab: Lab) -> None:
    lab.queue(PAPAT, "test")
    lab.job(PAPAT, "job-p", "waiting", "waiting", "running", "complete")
    rc, out, _ = lab.run(f"{PAPAT},{KOPTER}", POLL_SECS="0.05")
    assert rc == 0, out
    assert not [c for c in lab.calls() if c.endswith(KOPTER)]
    assert "cancel:job-p" not in lab.calls()


def test_a_job_that_never_starts_is_cancelled_and_the_next_queue_used(lab: Lab) -> None:
    lab.queue(PAPAT, "test", running=True)
    lab.queue(KOPTER, "waiting")
    lab.job(PAPAT, "job-p", "waiting")
    lab.job(KOPTER, "job-k", "running", "complete", machine="kopter")
    rc, out, took = lab.run(f"{PAPAT},{KOPTER}", BUSY_WAIT_SECS="1")
    assert rc == 0, out
    calls = lab.calls()
    assert "cancel:job-p" in calls
    assert "cancel:job-k" not in calls
    assert calls.index("cancel:job-p") < calls.index(f"submit:{KOPTER}")
    assert took < AT_ONCE
    assert "ran on kopter" in lab.summary()


def test_every_queue_unavailable_fails_with_each_machine_state(lab: Lab) -> None:
    lab.queue(PAPAT, "reserve")
    lab.queue(KOPTER, "offline")
    rc, out, took = lab.run(f"{PAPAT},{KOPTER}")
    assert rc == 1
    assert not [c for c in lab.calls() if c.startswith(("submit", "cancel"))]
    assert f"{PAPAT}: no agent can take a job (a0=reserve)" in out
    assert f"{KOPTER}: no agent can take a job (a0=offline)" in out
    assert took < AT_ONCE


def test_every_queue_busy_fails_within_the_total_limit(lab: Lab) -> None:
    lab.queue(PAPAT, "test", running=True)
    lab.queue(KOPTER, "provision", running=True)
    lab.job(PAPAT, "job-p", "waiting")
    lab.job(KOPTER, "job-k", "waiting")
    rc, out, took = lab.run(f"{PAPAT},{KOPTER}", TOTAL_LIMIT_SECS="2")
    assert rc == 1
    assert "cancel:job-p" in lab.calls()
    assert "cancel:job-k" in lab.calls()
    assert "job not started" in out
    assert took < AT_ONCE


def test_a_provision_failure_moves_to_the_next_machine_not_a_test_failure(lab: Lab) -> None:
    lab.queue(PAPAT, "waiting")
    lab.queue(KOPTER, "waiting")
    lab.job(PAPAT, "job-p", "running", "complete", results={"provision_status": 1})
    lab.job(KOPTER, "job-k", "running", "complete", machine="kopter")
    rc, out, _ = lab.run(f"{PAPAT},{KOPTER}")
    assert rc == 0, out
    assert "cancel:job-p" not in lab.calls()
    assert "provisioning failed" in lab.summary()
    assert "ran on kopter" in lab.summary()


def test_a_slow_provision_failure_leaves_the_next_machine_its_wait(lab: Lab) -> None:
    lab.queue(PAPAT, "waiting")
    lab.queue(KOPTER, "waiting")
    provisioning = ["provision"] * 12
    failed = {"provision_status": 1}
    lab.job(PAPAT, "job-p", *provisioning, "complete", results=failed, poll={"hang": True})
    lab.job(KOPTER, "job-k", "waiting", "running", "complete", machine="kopter")
    # Provisioning alone outlasts the limit on the search for a machine.
    rc, out, _ = lab.run(f"{PAPAT},{KOPTER}", TOTAL_LIMIT_SECS="3", WATCH_SECS="0.3")
    assert rc == 0, out
    assert "cancel:job-k" not in lab.calls()
    assert "ran on kopter" in lab.summary()


def test_a_provision_failure_on_the_last_machine_fails_the_run(lab: Lab) -> None:
    lab.queue(PAPAT, "waiting")
    lab.job(PAPAT, "job-p", "running", "complete", results={"provision_status": 1})
    rc, out, _ = lab.run(PAPAT)
    assert rc == 1
    assert "provisioning failed" in out


def test_a_poll_that_hangs_after_the_job_completed_is_stopped(lab: Lab) -> None:
    lab.queue(PAPAT, "waiting")
    lab.job(PAPAT, "job-p", "running", "complete", poll={"out": "tests ran", "hang": True})
    rc, out, took = lab.run(PAPAT)
    assert rc == 0, out
    assert took < AT_ONCE
    assert "poll is still running: stopping it" in out


def test_a_failing_test_is_a_failure_and_stays_on_its_machine(lab: Lab) -> None:
    lab.queue(PAPAT, "waiting")
    lab.queue(KOPTER, "waiting")
    lab.job(PAPAT, "job-p", "running", "complete", results={"test_status": 1})
    rc, out, _ = lab.run(f"{PAPAT},{KOPTER}")
    assert rc == 1
    assert f"submit:{KOPTER}" not in lab.calls()
    assert "test_status: 1" in out


def test_a_sole_queue_held_by_a_sibling_keeps_waiting_past_the_short_limit(lab: Lab) -> None:
    lab.queue(PAPAT, "test", running=True)
    lab.job(PAPAT, "job-p", "waiting", "waiting", "waiting", "waiting", "running", "complete")
    rc, out, took = lab.run(PAPAT, BUSY_WAIT_SECS="0", POLL_SECS="0.3")
    assert rc == 0, out
    assert "cancel:job-p" not in lab.calls()
    assert took > 1


def test_a_sole_queue_with_nothing_free_gives_up_at_its_own_limit(lab: Lab) -> None:
    lab.queue(PAPAT, "test", running=True)
    lab.job(PAPAT, "job-p", "waiting")
    rc, _out, took = lab.run(PAPAT, BUSY_WAIT_SECS="0", WAIT_LIMIT_SECS="2")
    assert rc == 1
    assert "cancel:job-p" in lab.calls()
    assert 1 <= took < AT_ONCE


def test_a_sole_queue_that_stays_reserved_fails_after_its_grace(lab: Lab) -> None:
    lab.queue(PAPAT, "reserve")
    lab.job(PAPAT, "job-p", "waiting")
    rc, out, took = lab.run(PAPAT, NOAGENT_SECS="1")
    assert rc == 1
    assert "a0=reserve" in out
    assert "cancel:job-p" in lab.calls()
    assert took < AT_ONCE


def test_sigterm_cancels_our_job_and_only_ours(lab: Lab) -> None:
    lab.queue(PAPAT, "test", running=True)
    lab.job(PAPAT, "job-p", "waiting")
    proc = lab.start(PAPAT, WAIT_LIMIT_SECS="60")
    deadline = time.monotonic() + 60
    while "status:job-p" not in lab.calls() and time.monotonic() < deadline:
        time.sleep(0.05)
    proc.send_signal(signal.SIGTERM)
    out, _ = proc.communicate(timeout=RUN_LIMIT)
    assert proc.returncode == 143, out
    cancels = [c for c in lab.calls() if c.startswith("cancel")]
    assert cancels == ["cancel:job-p"]


def test_a_cancel_that_did_not_take_is_asked_again_until_the_job_is_cancelled(lab: Lab) -> None:
    lab.script[f"queue-status:{PAPAT}"] = [
        queue(PAPAT, "test", running=True),
        queue(PAPAT, "reserve"),
    ]
    lab.job(PAPAT, "job-p", "waiting", "test", "test", "cancelled")
    rc, out, _ = lab.run(PAPAT, CANCEL_TRIES="5")
    assert rc == 1, out
    cancels = [c for c in lab.calls() if c.startswith("cancel")]
    assert cancels == ["cancel:job-p"] * 3, out
    assert "still" not in out


def test_a_job_that_stays_running_after_every_cancel_is_reported(lab: Lab) -> None:
    lab.script[f"queue-status:{PAPAT}"] = [
        queue(PAPAT, "test", running=True),
        queue(PAPAT, "reserve"),
    ]
    lab.job(PAPAT, "job-p", "waiting", "test")
    rc, out, _ = lab.run(PAPAT, CANCEL_TRIES="3")
    assert rc == 1, out
    assert [c for c in lab.calls() if c.startswith("cancel")] == ["cancel:job-p"] * 3
    assert "job job-p is still test after 3 cancels" in out


def test_a_job_the_lab_dropped_is_submitted_again(lab: Lab) -> None:
    lab.queue(PAPAT, "waiting")
    lab.job(PAPAT, "job-p", "running", "complete", results={"provision_status": 0})
    lab.script[f"submit:{PAPAT}"] = ["job-p", "job-q"]
    lab.script["status:job-q"] = ["running", "complete"]
    lab.script["poll:job-q"] = [""]
    lab.script["results:job-q"] = [json.dumps({"test_status": 0})]
    lab.script["artifacts:job-q"] = [{"machine": "papat"}]
    lab.script["cancel:job-q"] = [""]
    rc, out, _ = lab.run(PAPAT)
    assert rc == 0, out
    assert lab.calls().count(f"submit:{PAPAT}") == 2
    assert "job-p was dropped by the lab" in lab.summary()
    assert "ran on papat (queue" in lab.summary()
    assert "job job-q" in lab.summary()


def test_a_lab_that_keeps_dropping_the_job_fails_the_run(lab: Lab) -> None:
    lab.queue(PAPAT, "waiting")
    lab.job(PAPAT, "job-p", "running", "complete", results={"provision_status": 0})
    rc, out, _ = lab.run(PAPAT, DROP_TRIES="1")
    assert rc == 1
    assert lab.calls().count(f"submit:{PAPAT}") == 2
    assert "test_status: none" in out


def test_a_cancelled_job_is_not_taken_for_a_dropped_one(lab: Lab) -> None:
    lab.queue(PAPAT, "waiting")
    lab.job(PAPAT, "job-p", "running", "cancelled", results={"provision_status": 0})
    rc, _, _ = lab.run(PAPAT)
    assert rc == 1
    assert lab.calls().count(f"submit:{PAPAT}") == 1


def test_a_soak_reaches_the_machine_with_its_settings_and_its_own_limits(lab: Lab) -> None:
    lab.queue(PAPAT, "waiting")
    lab.job(PAPAT, "job-p", "running", "complete")
    proc = lab.start(
        PAPAT,
        suite="soak",
        TESTFLINGER_ENV="SOAK_ENGINE=parakeet SOAK_HOURS=2.5 SOAK_SEGMENT=2",
        TEST_SECS="15000",
    )
    out, _ = proc.communicate(timeout=RUN_LIMIT)
    assert proc.returncode == 0, out
    job = (lab.root / "submitted.yaml").read_text()
    assert (
        "sudo MYNA_NPU_KEYWORDS= SOAK_ENGINE=parakeet SOAK_HOURS=2.5 SOAK_SEGMENT=2 timeout" in job
    )
    assert "--kill-after=60 15000 myna/tests/testflinger/soak.sh" in job
    assert "global_timeout: 16800" in job
    assert "distro: noble" in job


@pytest.mark.parametrize("env", ["A=1; reboot", "a=1", "A=$(id)", "A=1  B=2"])
def test_a_suite_environment_that_is_not_plain_words_is_refused(lab: Lab, env: str) -> None:
    lab.queue(PAPAT, "waiting")
    proc = lab.start(PAPAT, suite="soak", TESTFLINGER_ENV=env)
    out, _ = proc.communicate(timeout=RUN_LIMIT)
    assert proc.returncode == 2, out
    assert not [c for c in lab.calls() if c.startswith("submit")]


def test_a_long_soak_keeps_the_machine_and_its_quiet_limit_when_asked(lab: Lab) -> None:
    lab.queue(PAPAT, "waiting")
    lab.job(PAPAT, "job-p", "running", "complete")
    proc = lab.start(
        PAPAT,
        suite="soak",
        TEST_SECS="43000",
        OUTPUT_SECS="7200",
        TESTFLINGER_SKIP_PROVISION="1",
    )
    out, _ = proc.communicate(timeout=RUN_LIMIT)
    assert proc.returncode == 0, out
    job = (lab.root / "submitted.yaml").read_text()
    assert "output_timeout: 7200" in job
    assert "global_timeout: 44800" in job
    assert "skip: true" in job


def test_a_detached_job_is_submitted_and_left_running(lab: Lab) -> None:
    lab.queue(PAPAT, "waiting")
    lab.job(PAPAT, "job-p", "running")
    rc, out, took = lab.run(PAPAT, DETACH="1")
    assert rc == 0, out
    calls = lab.calls()
    assert f"submit:{PAPAT}" in calls
    assert not [c for c in calls if c.startswith(("status", "poll", "cancel", "results"))]
    assert (
        lab.tree / "tests/testflinger/out/accuracy/detached-job-id"
    ).read_text().strip() == "job-p"
    assert not (lab.tree / "tests/testflinger/out/accuracy/job-id").exists()
    assert took < AT_ONCE


def test_a_detached_job_is_collected_when_it_completes(lab: Lab) -> None:
    lab.job(PAPAT, "job-p", "running", "running", "complete", machine="c29946")
    rc, out, _ = lab.run(PAPAT, COLLECT_JOB="job-p", COLLECT_POLL_SECS="0.1")
    assert rc == 0, out
    calls = lab.calls()
    assert not [c for c in calls if c.startswith(("submit", "cancel"))]
    assert "artifacts:job-p" in calls
    assert "ran on c29946" in lab.summary()


def test_a_collect_that_runs_out_of_time_leaves_the_job_running(lab: Lab) -> None:
    lab.job(PAPAT, "job-p", "running")
    rc, out, _ = lab.run(PAPAT, COLLECT_JOB="job-p", COLLECT_POLL_SECS="0.1", COLLECT_SECS="1")
    assert rc == 3, out
    assert "keeps running" in out
    assert "cancel:job-p" not in lab.calls()


def test_a_sole_machine_between_two_jobs_gets_time_to_come_back(lab: Lab) -> None:
    lab.job(PAPAT, "job-p", "waiting", "waiting", "running", "complete")
    lab.script[f"queue-status:{PAPAT}"] = [
        queue(PAPAT, "reserve"),
        queue(PAPAT, "reserve"),
        queue(PAPAT, "waiting"),
    ]
    rc, out, _ = lab.run(PAPAT, NOAGENT_SECS="30", POLL_SECS="0.2")
    assert rc == 0, out
    assert "cancel:job-p" not in lab.calls()
    assert "waiting for one" in out


def _repo_with_a_commit(tmp_path: Path) -> tuple[Path, str]:
    repo = tmp_path / "repo"
    repo.mkdir()
    git = ["git", "-C", str(repo), "-c", "user.name=t", "-c", "user.email=t@example.com"]
    subprocess.run([*git, "init", "-q", "-b", "main"], check=True)  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
    subprocess.run([*git, "commit", "-q", "--allow-empty", "-m", "one"], check=True)  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
    sha = subprocess.run(  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
        [*git, "rev-parse", "HEAD"], check=True, capture_output=True, text=True
    ).stdout.strip()
    return repo, sha


def _resolve(repo: Path, ref: str) -> subprocess.CompletedProcess[str]:
    return subprocess.run(  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
        [str(REPO / "tests/testflinger/resolve-ref.sh"), ref],
        cwd=repo,
        capture_output=True,
        text=True,
        check=False,
    )


def test_resolve_ref_expands_an_abbreviated_sha_and_names(tmp_path):
    repo, sha = _repo_with_a_commit(tmp_path)
    subprocess.run(["git", "-C", str(repo), "tag", "v1"], check=True)  # noqa: S603, S607 - trusted local argv; approval in lint-suppressions.toml
    for ref in (sha[:9], sha, "v1", "main"):
        done = _resolve(repo, ref)
        assert done.stdout.strip() == sha, (ref, done.stderr)


def test_resolve_ref_refuses_a_ref_that_names_nothing(tmp_path):
    repo, _ = _repo_with_a_commit(tmp_path)
    done = _resolve(repo, "deadbeef0")
    assert done.returncode == 1
    assert "names no commit" in done.stderr
