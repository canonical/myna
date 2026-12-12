"""``e2e-tests/run-suite.sh``: a suite that did not run never reads as a pass.

The runner is copied beside stand-in suites and driven with a fake ``lxc``, so
these cover what it decides before and after a suite, not the suites.
"""

from __future__ import annotations

import datetime
import os
import re
import shutil
import subprocess
from pathlib import Path

import pytest

pytestmark = pytest.mark.repo_tree

REPO = Path(__file__).resolve().parents[2]
SUITES = REPO / "e2e-tests" / "suites"

if shutil.which("jq") is None:
    pytest.skip("jq is needed by the e2e runner", allow_module_level=True)

FAKE_LXC = """#!/bin/sh
[ -z "${FAKE_LXC_LOG:-}" ] || echo "$*" >> "$FAKE_LXC_LOG"
case "$*" in
    *"snap refresh --channel"*)
        [ -n "${FAKE_REFRESH_ERR:-}" ] || exit 0
        n=$(cat "$FAKE_REFRESH_COUNT" 2>/dev/null || echo 0)
        echo $((n + 1)) > "$FAKE_REFRESH_COUNT"
        [ "$n" -ge "${FAKE_REFRESH_FAILS:-99}" ] || { echo "error: $FAKE_REFRESH_ERR" >&2; exit 1; } ;;
    query*) echo '[{"name": "rig"}]' ;;
    *cloud-init*) echo done ;;
    # snap list truncates a branch channel; snap info does not.
    *"snap list"*) echo "myna-parakeet 0.3.3 90 latest/edge/…" ;;
    *"snap info"*) echo "tracking:     latest/edge/main" ;;
    *"file pull"*) for last; do :; done; [ -z "${FAKE_OUT:-}" ] || cp -r "$FAKE_OUT" "${last}out" ;;
    *journalctl*) [ -n "${FAKE_NO_JOURNAL:-}" ] || echo "Dec 11 12:00:00 vm kernel: Linux" ;;
esac
"""


def _executable(path: Path, text: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text)
    path.chmod(0o755)


@pytest.fixture
def rig(tmp_path: Path) -> Path:
    for name in ("run-suite.sh", "run-matrix.sh", "vm/lib.sh"):
        target = tmp_path / "e2e-tests" / name
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy(REPO / "e2e-tests" / name, target)
    _executable(tmp_path / "e2e-tests/tools/cpu-sample.sh", "#!/bin/sh\nexec /bin/sleep 30\n")
    shutil.copy(REPO / "e2e-tests/tools/inconclusive.py", tmp_path / "e2e-tests/tools/")
    _executable(tmp_path / "dev/timed.sh", "#!/bin/sh\n")
    _executable(tmp_path / "tests/lib/apparmor_denials.py", "")
    _executable(tmp_path / "bin/lxc", FAKE_LXC)
    _executable(tmp_path / "bin/sleep", "#!/bin/sh\n")
    (tmp_path / "client/data/glib-2.0/schemas").mkdir(parents=True)
    channels = tmp_path / "client/myna-config/data/snap-channels"
    channels.parent.mkdir(parents=True)
    shutil.copy(REPO / "client/myna-config/data/snap-channels", channels)
    (tmp_path / "client/data/glib-2.0/schemas/a.gschema.xml").write_text("")
    (tmp_path / "myna-config").write_text("")
    subprocess.run(["git", "init", "-q", str(tmp_path)], check=True)
    _suite(tmp_path, "plain")
    return tmp_path


def _suite(rig: Path, name: str, *headers: str, body: str = "exit 0") -> None:
    lines = ["#!/usr/bin/env bash", "# snapshot: rig", "# shard: 1", *headers, body]
    _executable(rig / "e2e-tests/suites" / f"{name}.sh", "\n".join(lines) + "\n")


def _run(rig: Path, *args: str, script: str = "run-suite.sh", **env: str) -> tuple[int, str, str]:
    summary = rig / "summary"
    summary.write_text("")
    keep = {k: v for k, v in os.environ.items() if not k.startswith("E2E_")}
    done = subprocess.run(
        [str(rig / "e2e-tests" / script), *args],
        capture_output=True,
        text=True,
        env={
            **keep,
            "PATH": f"{rig / 'bin'}:{os.environ['PATH']}",
            "E2E_POOL": "",
            "GITHUB_STEP_SUMMARY": str(summary),
            **env,
        },
    )
    return done.returncode, done.stdout + done.stderr, summary.read_text()


def _suites(rig: Path, *names: str, **env: str) -> tuple[int, str, str]:
    return _run(rig, "--release", "noble", "--binary", str(rig / "myna-config"), *names, **env)


def test_a_suite_skipped_for_a_missing_input_fails_the_run(rig: Path) -> None:
    _suite(rig, "needy", "# requires: E2E_NEEDED")
    rc, out, summary = _suites(rig)
    assert rc != 0, out
    assert "needy` SKIPPED, E2E_NEEDED is not set" in summary


def test_a_suite_with_its_input_runs(rig: Path) -> None:
    _suite(rig, "needy", "# requires: E2E_NEEDED")
    rc, out, summary = _suites(rig, E2E_NEEDED="1")
    assert rc == 0, out
    assert "SKIPPED" not in summary


def test_an_opt_in_suite_is_left_out_unless_named(rig: Path) -> None:
    _suite(rig, "soak", "# opt-in", "# requires: E2E_SOAK")
    rc, out, summary = _suites(rig)
    assert rc == 0, out
    assert "soak` not run, opt-in" in summary
    rc, out, _ = _suites(rig, "soak")
    assert rc != 0, out


def test_the_charlie_evals_suite_runs_where_the_corpus_is_and_never_on_ci(rig: Path) -> None:
    _suite(
        rig, "charlie", "# opt-in", "# requires: E2E_CHARLIE_DIR", body="echo dir=$E2E_CHARLIE_DIR"
    )
    home = rig / "home"
    (home / "myna-charlie-evals").mkdir(parents=True)
    rc, out, summary = _suites(rig, HOME=str(home), GITHUB_ACTIONS="")
    assert "charlie` not run, opt-in (E2E_CHARLIE_DIR)" in summary
    (home / "myna-charlie-evals/manifest.json").write_text("{}")
    rc, out, summary = _suites(rig, HOME=str(home), GITHUB_ACTIONS="")
    assert rc == 0, out
    assert f"dir={home}/myna-charlie-evals" in out
    elsewhere = rig / "elsewhere"
    (elsewhere / "manifest.json").parent.mkdir()
    (elsewhere / "manifest.json").write_text("{}")
    rc, out, _ = _suites(rig, HOME=str(home), GITHUB_ACTIONS="", MYNA_CHARLIE_EVALS=str(elsewhere))
    assert f"dir={elsewhere}" in out
    rc, out, summary = _suites(rig, HOME=str(home), GITHUB_ACTIONS="true")
    assert "charlie` not run, opt-in (E2E_CHARLIE_DIR)" in summary


def test_a_suite_for_another_desktop_is_listed_not_passed(rig: Path) -> None:
    _suite(rig, "shell", "# desktops: gnome", body="exit 1")
    rc, out, summary = _suites(rig, E2E_DESKTOP="kde")
    assert rc == 0, out
    assert "shell` not run, gnome only" in summary


def test_a_run_in_which_nothing_ran_fails(rig: Path) -> None:
    _suite(rig, "shell", "# desktops: gnome")
    rc, out, _ = _suites(rig, "shell", E2E_DESKTOP="kde")
    assert rc != 0, out


def test_each_backend_revision_tested_is_in_the_summary(rig: Path) -> None:
    rc, out, summary = _suites(rig, E2E_BACKEND_CHANNEL="latest/edge/main")
    assert rc == 0, out
    assert "myna-parakeet 90 (latest/edge/main)" in summary


def _lxc_calls(rig: Path, *names: str, **env: str) -> tuple[int, str, list[str]]:
    log = rig / "lxc.log"
    log.write_text("")
    rc, out, _ = _suites(rig, *names, E2E_RUN_SUFFIX="-t", FAKE_LXC_LOG=str(log), **env)
    return rc, out, log.read_text().splitlines()


def test_suites_from_one_snapshot_share_one_set_up_copy(rig: Path) -> None:
    _suite(rig, "other")
    rc, out, calls = _lxc_calls(rig, E2E_BACKEND_CHANNEL="latest/edge/main")
    assert rc == 0, out
    copies = [c for c in calls if c.startswith("copy ")]
    assert copies[0].startswith("copy myna-e2e-noble/rig myna-e2e-noble-prep-t-rig "), copies
    assert [c.split()[1] for c in copies[1:]] == ["myna-e2e-noble-prep-t-rig/prepared"] * 2
    assert (
        sum(c.endswith("snap refresh --channel=latest/edge/main myna-parakeet") for c in calls) == 1
    )
    assert "snapshot myna-e2e-noble-prep-t-rig prepared" in calls
    assert calls[-1] == "delete --force myna-e2e-noble-prep-t-rig", calls[-3:]


def test_a_lone_suite_from_a_snapshot_is_set_up_in_its_own_copy(rig: Path) -> None:
    rc, out, calls = _lxc_calls(rig, E2E_BACKEND_CHANNEL="latest/edge/main")
    assert rc == 0, out
    assert [c.split()[1] for c in calls if c.startswith("copy ")] == ["myna-e2e-noble/rig"]
    assert (
        sum(c.endswith("snap refresh --channel=latest/edge/main myna-parakeet") for c in calls) == 1
    )


def test_a_suite_on_the_stores_myna_is_not_set_up(rig: Path) -> None:
    _suite(rig, "other")
    _suite(rig, "upgrade", "# myna: store")
    rc, out, calls = _lxc_calls(rig, E2E_BACKEND_CHANNEL="latest/edge/main")
    assert rc == 0, out
    sources = [c.split()[1] for c in calls if c.startswith("copy ")]
    # plain and other share one set-up copy; upgrade starts from the snapshot.
    assert sources == [
        "myna-e2e-noble/rig",
        "myna-e2e-noble-prep-t-rig/prepared",
        "myna-e2e-noble-prep-t-rig/prepared",
        "myna-e2e-noble/rig",
    ], sources
    assert sum(c.endswith("--channel=latest/edge/main myna-parakeet") for c in calls) == 1


def _refresh(rig: Path, err: str, fails: int) -> tuple[int, str, int]:
    count = rig / "refreshes"
    count.write_text("0")
    rc, out, _ = _suites(
        rig,
        E2E_BACKEND_CHANNEL="latest/edge/main",
        FAKE_REFRESH_ERR=err,
        FAKE_REFRESH_FAILS=str(fails),
        FAKE_REFRESH_COUNT=str(count),
    )
    return rc, out, int(count.read_text())


def test_a_refresh_the_store_refused_is_tried_again(rig: Path) -> None:
    rc, out, _ = _refresh(rig, "unable to contact snap store", 2)
    assert rc == 0, out
    assert "STORE: refreshing myna-parakeet failed on the store (2 of 4)" in out


def test_a_store_that_stays_down_fails_the_run_after_four_tries(rig: Path) -> None:
    rc, out, tries = _refresh(rig, "unable to contact snap store", 99)
    assert rc != 0, out
    assert tries == 4
    assert "failed on the store 4 times; the run fails" in out
    assert "== plain: done" not in out


def test_a_refresh_refused_for_another_reason_fails_at_once(rig: Path) -> None:
    rc, out, tries = _refresh(rig, 'snap "myna-parakeet" has no "latest/edge/main" channel', 99)
    assert rc != 0, out
    assert tries == 1
    assert "STORE" not in out


def test_a_failed_suite_prints_the_backend_revisions(rig: Path) -> None:
    _suite(rig, "plain", body="exit 1")
    rc, out, _ = _suites(rig)
    assert rc != 0
    assert "myna-parakeet 0.3.3 90" in out


def test_a_suite_with_apparmor_denials_is_not_reported_done_ok(rig: Path) -> None:
    _executable(rig / "tests/lib/apparmor_denials.py", "raise SystemExit(1)\n")
    rc, out, _ = _suites(rig)
    assert rc != 0
    assert "== plain: done rc=1 " in out


def test_a_suite_whose_journal_could_not_be_read_is_not_reported_done_ok(rig: Path) -> None:
    rc, out, summary = _suites(rig, FAKE_NO_JOURNAL="1")
    assert rc != 0
    assert "== plain: done rc=1 " in out
    assert "plain` FAILED on AppArmor denials" in summary


def test_the_matrix_table_names_what_ran_and_what_was_skipped(rig: Path) -> None:
    _suite(rig, "needy", "# requires: E2E_NEEDED")
    # The matrix builds once; the stand-in build is the binary already there.
    (rig / "e2e-tests/.run").mkdir()
    (rig / "e2e-tests/.run/myna-config").write_text("")
    _executable(rig / "bin/workshop", "#!/bin/sh\n")
    _executable(rig / "dev/version.sh", "#!/bin/sh\necho 0\n")
    rc, out, _ = _run(rig, "--targets", "gnome:noble", script="run-matrix.sh")
    assert rc != 0, out
    assert re.search(r"gnome:noble\s+plain\s+pass", out), out
    assert re.search(r"gnome:noble\s+needy\s+SKIPPED", out), out


def test_an_empty_dictation_on_a_starved_guest_fails_once_with_the_numbers(rig: Path) -> None:
    now = datetime.datetime.now(datetime.UTC)
    out = rig / "guest-out"
    out.mkdir()
    rows = [
        f"{(now - datetime.timedelta(seconds=b)).strftime('%H:%M:%S.%f')} 30 14 50 1.33"
        for b in range(60, -3, -1)
    ]
    (out / "cpu-guest.log").write_text("\n".join(rows) + "\n")
    runs = rig / "runs"
    _suite(
        rig,
        "plain",
        body=f'echo x >> "{runs}"; echo "FAIL: Parakeet: something is typed"; exit 1',
    )
    rc, text, summary = _suites(rig, FAKE_OUT=str(out))
    assert rc != 0, text
    assert len(runs.read_text().split()) == 1, text
    assert "note: guest starved before" in text
    assert "INCONCLUSIVE" not in summary


def _header(suite: Path, key: str) -> list[str]:
    found = re.search(rf"^# {key}: (.*)$", suite.read_text(), re.M)
    return found.group(1).split() if found else []


def _real_suites() -> list[Path]:
    return sorted(p for p in SUITES.glob("*.sh") if p.name != "lib.sh")


@pytest.mark.parametrize("suite", _real_suites(), ids=lambda p: p.stem)
def test_a_suite_declares_every_input_it_cannot_run_without(suite: Path) -> None:
    code = "\n".join(line for line in suite.read_text().splitlines() if not line.startswith("#"))
    used = set(re.findall(r"\$\{?(E2E_[A-Z]+_(?:SNAP|DEB|DIR))\b(?!:-)", code))
    # Optional sideloads, guarded by a test for the variable.
    used -= {v for v in used if re.search(rf'-[nz] "\$\{{{v}:-\}}"', code)}
    # backends names the FunASR and Nemotron snaps through ${!snapvar}.
    if "snapvar=E2E_${M}_SNAP" in code:
        used |= {"E2E_FUNASR_SNAP", "E2E_NEMOTRON_SNAP"}
    if "# diarization: sideload" in suite.read_text():
        used.add("E2E_DIARIZATION_SNAP")
    assert used <= set(_header(suite, "requires"))


@pytest.mark.parametrize("suite", _real_suites(), ids=lambda p: p.stem)
def test_a_suite_that_logs_gnome_in_again_is_gnome_only(suite: Path) -> None:
    unguarded = re.search(r"^gnome_relogin\b", suite.read_text(), re.M)
    if unguarded:
        assert _header(suite, "desktops") == ["gnome"]


@pytest.mark.parametrize("suite", _real_suites(), ids=lambda p: p.stem)
def test_a_suite_does_not_skip_a_case_for_a_missing_input(suite: Path) -> None:
    assert not re.search(r"SKIP.*\(no E2E_", suite.read_text())


@pytest.mark.parametrize("suite", _real_suites(), ids=lambda p: p.stem)
def test_a_suite_installs_from_the_runs_channel(suite: Path) -> None:
    # BACKEND_CHANNEL_OPT (suites/lib.sh) is the run's channel; a literal one
    # tests an older revision than the commit's.
    code = "\n".join(
        line for line in suite.read_text().splitlines() if not line.lstrip().startswith("#")
    )
    assert not re.search(r"--(edge|beta|candidate|stable)\b|--channel=[\w/]", code)
