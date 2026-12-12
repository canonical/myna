"""``e2e-tests/ci-backends.sh``: E2E never tests stale backends unannounced.

Driven with a fake ``gh`` (the commit's snaps.yml run) and a fake ``curl``
(the store's answer for a channel).
"""

from __future__ import annotations

import json
import os
import shutil
import subprocess
from pathlib import Path

import pytest

pytestmark = pytest.mark.repo_tree

SCRIPT = Path(__file__).resolve().parents[2] / "e2e-tests" / "ci-backends.sh"
BACKENDS = (
    "parakeet",
    "whisper",
    "funasr",
    "nemotron",
    "indicconformer",
    "text",
    "translation",
    "piper",
)

if shutil.which("jq") is None:
    pytest.skip("jq is needed to read the run", allow_module_level=True)

FAKE_GH = """#!/bin/bash
# A fail-list or fail-view file fails that call once, as an API error does.
if [ -e "$FAKE/fail-$2" ]; then rm "$FAKE/fail-$2"; echo "HTTP 502" >&2; exit 1; fi
filter=${@: -1}
case "$2" in
    list) jq -r "$filter" "$FAKE/runs.json" ;;
    view) jq -r "$filter" "$FAKE/run.json" ;;
esac
"""


def _job(snap: str, conclusion: str, arch: str = "amd64") -> dict[str, str]:
    return {
        "name": f"build ({snap}, {arch})",
        "status": "completed",
        "conclusion": conclusion,
    }


def _channel(
    tmp_path: Path,
    jobs: list[dict[str, str]] | None,
    store: dict[str, str] | None = None,
    fail: tuple[str, ...] = (),
    **env: str,
) -> tuple[int, str, str, str]:
    """Returns the exit status, the channel output, the summary and the log."""
    for call in fail:
        (tmp_path / f"fail-{call}").touch()
    channel = env.get("WANT", "latest/edge/main")
    results = [
        {
            "name": f"myna-{name}",
            "result": "download",
            "effective-channel": (store or {}).get(name, channel),
            "snap": {"revision": 40 + i},
        }
        for i, name in enumerate(BACKENDS)
    ]
    (tmp_path / "store.json").write_text(json.dumps({"results": results}))
    runs = [] if jobs is None else [{"databaseId": 7}]
    (tmp_path / "runs.json").write_text(json.dumps(runs))
    (tmp_path / "run.json").write_text(json.dumps({"status": "completed", "jobs": jobs or []}))
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir(exist_ok=True)
    for name, text in (
        ("gh", FAKE_GH),
        ("curl", '#!/bin/sh\ncat "$FAKE/store.json"\n'),
        ("sleep", "#!/bin/sh\n"),
    ):
        (bin_dir / name).write_text(text)
        (bin_dir / name).chmod(0o755)
    output, summary = tmp_path / "output", tmp_path / "summary"
    output.write_text("")
    summary.write_text("")
    done = subprocess.run(
        [str(SCRIPT)],
        capture_output=True,
        text=True,
        env={
            **os.environ,
            "PATH": f"{bin_dir}:{os.environ['PATH']}",
            "FAKE": str(tmp_path),
            "GITHUB_OUTPUT": str(output),
            "GITHUB_STEP_SUMMARY": str(summary),
            "GITHUB_REPOSITORY": "canonical/myna",
            "SHA": "abc",
            "BRANCH": "main",
            "REF_TYPE": "branch",
            "UPGRADE": "",
            "FORK": "false",
            "PUBLISH": "true",
            **env,
        },
    )
    out = output.read_text().strip().removeprefix("channel=")
    return done.returncode, out, summary.read_text(), done.stdout + done.stderr


def test_published_backends_are_named_with_their_revisions(tmp_path: Path) -> None:
    rc, channel, summary, log = _channel(tmp_path, [_job("parakeet", "success")])
    assert (rc, channel) == (0, "latest/edge/main"), log
    assert "myna-parakeet latest/edge/main rev 40" in summary
    assert "myna-translation latest/edge/main rev 46" in summary


@pytest.mark.parametrize("conclusion", ["failure", "cancelled"])
def test_a_backend_that_did_not_publish_fails_the_job(tmp_path: Path, conclusion: str) -> None:
    jobs = [_job("parakeet", "success"), _job("translation", conclusion)]
    rc, _, summary, log = _channel(tmp_path, jobs)
    assert rc != 0, log
    assert "build (translation, amd64)" in summary


def test_only_the_architecture_under_test_counts(tmp_path: Path) -> None:
    jobs = [_job("parakeet", "success"), _job("parakeet", "failure", "arm64")]
    rc, channel, _, log = _channel(tmp_path, jobs)
    assert (rc, channel) == (0, "latest/edge/main"), log


def test_a_snap_the_suites_build_themselves_does_not_count(tmp_path: Path) -> None:
    jobs = [_job("parakeet", "success"), _job("diarization", "failure")]
    rc, channel, _, log = _channel(tmp_path, jobs)
    assert (rc, channel) == (0, "latest/edge/main"), log


@pytest.mark.parametrize("call", ["list", "view"])
def test_an_api_error_is_waited_out(tmp_path: Path, call: str) -> None:
    rc, channel, _, log = _channel(tmp_path, [_job("parakeet", "success")], fail=(call,))
    assert (rc, channel) == (0, "latest/edge/main"), log


def test_a_commit_snaps_never_ran_for_fails_the_job(tmp_path: Path) -> None:
    rc, _, _, log = _channel(tmp_path, None)
    assert rc != 0, log


def test_a_channel_falling_back_to_its_parent_fails_the_job(tmp_path: Path) -> None:
    rc, _, summary, log = _channel(
        tmp_path, [_job("parakeet", "success")], store={"parakeet": "latest/edge"}
    )
    assert rc != 0, log
    assert "myna-parakeet" in summary


@pytest.mark.parametrize(
    "env",
    [
        {"FORK": "true"},
        {"PUBLISH": ""},
        {"BRANCH": "dependabot/cargo/x"},
        {"BRANCH": "bump-pins"},
        {"UPGRADE": "latest/edge/rc1"},
    ],
    ids=["fork", "not-publishing", "dependabot", "bump-pins", "upgrade"],
)
def test_where_nothing_publishes_the_store_is_used_and_said(
    tmp_path: Path, env: dict[str, str]
) -> None:
    rc, channel, summary, log = _channel(tmp_path, None, **env)
    assert (rc, channel) == (0, ""), log
    assert summary.startswith("backends: ")


def test_a_release_tag_publishes_to_edge(tmp_path: Path) -> None:
    rc, channel, _, log = _channel(
        tmp_path,
        [_job("parakeet", "success")],
        REF_TYPE="tag",
        BRANCH="v0.3.4",
        WANT="latest/edge",
    )
    assert (rc, channel) == (0, "latest/edge"), log


def test_another_branch_gets_mains_backends_without_a_snaps_run(tmp_path: Path) -> None:
    rc, channel, summary, log = _channel(tmp_path, None, BRANCH="feature/x")
    assert (rc, channel) == (0, "latest/edge/main"), log
    assert "feature/x does not publish" in summary
