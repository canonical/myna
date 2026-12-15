"""``e2e-tests/ci-backends.sh``: E2E never tests stale backends unannounced.

Driven with a fake ``gh`` (the commit's snaps.yml run and its artifacts) and
a fake ``curl`` (the store's answer for a channel).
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
    download)
        while [ $# -gt 0 ]; do
            case $1 in -n) name=$2; shift ;; -D) dir=$2; shift ;; esac
            shift
        done
        [ -d "$FAKE/artifacts/$name" ] || { echo "no artifact matches $name" >&2; exit 1; }
        mkdir -p "$dir" && cp -r "$FAKE/artifacts/$name/." "$dir/" ;;
esac
"""


def _job(snap: str, conclusion: str, arch: str = "amd64") -> dict[str, str]:
    return {
        "name": f"build ({snap}, {arch})",
        "status": "completed",
        "conclusion": conclusion,
    }


def _artifacts(tmp_path: Path, built: dict[str, list[str]]) -> None:
    """The snaps run's artifacts: BUILT's snaps with those files, and for
    every other backend only the revision its inputs were published as."""
    for name in BACKENDS:
        art = tmp_path / "artifacts" / f"snap-{name}-amd64"
        art.mkdir(parents=True)
        (art / "version").mkdir()
        (art / "version" / "version.metainfo.xml").write_text("<x/>")
        if name in built:
            for f in built[name]:
                (art / f).write_text(f)
        else:
            (art / "released-revision").write_text("12\n")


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
    done = subprocess.run(  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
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
            "EVENT": "push",
            "BRANCH_DIR": str(tmp_path / "branch-backends"),
            "UPGRADE": "",
            "FORK": "false",
            "PUBLISH": "true",
            **env,
        },
    )
    outputs = dict(line.split("=", 1) for line in output.read_text().splitlines())
    return (
        done.returncode,
        outputs.get("channel", ""),
        summary.read_text(),
        done.stdout + done.stderr,
    )


def test_published_backends_are_named_with_their_revisions(tmp_path: Path) -> None:
    rc, channel, summary, log = _channel(tmp_path, [_job("parakeet", "success")])
    assert (rc, channel) == (0, "latest/edge/main"), log
    assert "myna-parakeet: main's rev 40 (latest/edge/main)" in summary
    assert "myna-translation: main's rev 46 (latest/edge/main)" in summary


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
        {"PUBLISH": ""},
        {"BRANCH": "dependabot/cargo/x"},
        {"BRANCH": "bump-pins"},
        {"UPGRADE": "latest/edge/rc1"},
    ],
    ids=["not-publishing", "dependabot", "bump-pins", "upgrade"],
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


PR = {"BRANCH": "feature/x", "EVENT": "pull_request"}
PARAKEET = [
    "myna-parakeet_0.4.0+git5.abc_amd64.snap",
    "myna-parakeet+model-parakeet-int8.comp",
    "myna-parakeet+model-parakeet-fp32.comp",
]


def _outputs(tmp_path: Path) -> dict[str, str]:
    lines = (tmp_path / "output").read_text().splitlines()
    return dict(line.split("=", 1) for line in lines)


def test_a_pull_request_tests_the_backends_its_snaps_run_built(tmp_path: Path) -> None:
    _artifacts(tmp_path, {"parakeet": PARAKEET})
    rc, channel, summary, log = _channel(tmp_path, [_job("parakeet", "success")], **PR)
    assert (rc, channel) == (0, "latest/edge/main"), log
    assert _outputs(tmp_path)["branch"] == "parakeet"
    assert "myna-parakeet: branch build 0.4.0+git5.abc" in summary
    assert "myna-parakeet: main's" not in summary
    kept = sorted(f.name for f in (tmp_path / "branch-backends").iterdir())
    assert kept == [PARAKEET[1], PARAKEET[0]]


def test_a_manual_run_from_a_branch_tests_the_backends_its_snaps_run_built(
    tmp_path: Path,
) -> None:
    _artifacts(tmp_path, {"parakeet": PARAKEET})
    rc, channel, summary, log = _channel(
        tmp_path,
        [_job("parakeet", "success")],
        BRANCH="feature/x",
        EVENT="workflow_dispatch",
    )
    assert (rc, channel) == (0, "latest/edge/main"), log
    assert _outputs(tmp_path)["branch"] == "parakeet"
    assert "myna-parakeet: branch build 0.4.0+git5.abc" in summary


def test_a_pull_request_gets_mains_revision_of_what_it_did_not_build(
    tmp_path: Path,
) -> None:
    _artifacts(tmp_path, {"parakeet": PARAKEET})
    rc, _, summary, log = _channel(tmp_path, [_job("parakeet", "success")], **PR)
    assert rc == 0, log
    assert "myna-whisper: main's rev 41 (latest/edge/main)" in summary
    assert "myna-piper: main's rev 47 (latest/edge/main)" in summary


def test_a_pull_request_that_built_no_backend_gets_mains(tmp_path: Path) -> None:
    _artifacts(tmp_path, {})
    rc, channel, summary, log = _channel(tmp_path, [_job("parakeet", "success")], **PR)
    assert (rc, channel) == (0, "latest/edge/main"), log
    assert _outputs(tmp_path)["branch"] == ""
    assert "branch build" not in summary


def test_a_pull_requests_failed_snaps_run_fails_the_job(tmp_path: Path) -> None:
    _artifacts(tmp_path, {})
    jobs = [_job("parakeet", "success"), _job("whisper", "failure")]
    rc, _, summary, log = _channel(tmp_path, jobs, **PR)
    assert rc != 0, log
    assert "build (whisper, amd64)" in summary
    assert "INCONCLUSIVE" in log


def test_a_branch_build_without_the_component_the_suites_install_fails(
    tmp_path: Path,
) -> None:
    _artifacts(tmp_path, {"parakeet": [PARAKEET[0], PARAKEET[2]]})
    rc, _, summary, log = _channel(tmp_path, [_job("parakeet", "success")], **PR)
    assert rc != 0, log
    assert "lacks its model-parakeet-int8 component" in summary


def test_an_artifact_that_cannot_be_downloaded_fails_the_job(tmp_path: Path) -> None:
    rc, _, summary, log = _channel(tmp_path, [_job("parakeet", "success")], **PR)
    assert rc != 0, log
    assert "cannot download snap-parakeet-amd64" in summary


def test_a_forks_pull_request_gets_mains_backends_with_a_notice(tmp_path: Path) -> None:
    rc, channel, summary, log = _channel(tmp_path, None, FORK="true", PUBLISH="", **PR)
    assert (rc, channel) == (0, "latest/edge/main"), log
    assert "::notice" in log
    assert "myna-parakeet: main's rev 40" in summary


def test_publishing_waits_for_myna_and_says_the_channel_is_the_commits(
    tmp_path: Path,
) -> None:
    rc, _, summary, log = _channel(tmp_path, [_job("parakeet", "success"), _job("myna", "failure")])
    assert rc == 1, log
    assert "build (myna, amd64)" in summary
    rc, _, _, log = _channel(tmp_path, [_job("parakeet", "success"), _job("myna", "success")])
    assert rc == 0, log
    assert _outputs(tmp_path).get("own") == "true"


def test_a_pull_request_is_not_the_channels_commit(tmp_path: Path) -> None:
    _artifacts(tmp_path, {})
    jobs = [_job("parakeet", "success"), _job("myna", "failure")]
    rc, _, _, log = _channel(tmp_path, jobs, **PR)
    assert rc == 0, log
    assert "own" not in _outputs(tmp_path)
