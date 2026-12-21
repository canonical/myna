"""``e2e-tests/run-suite.sh``: a suite that did not run never reads as a pass.

The runner is copied beside stand-in suites and driven with a fake ``lxc``, so
these cover what it decides before and after a suite, not the suites.
"""

from __future__ import annotations

import datetime
import itertools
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
    *"ls /var/lib/snapd/cache"*) printf '%s\n' ${FAKE_CACHE_NAMES:-} ;;
    query*) echo '[{"name": "rig"}, {"name": "bare"}]' ;;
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
    channels = tmp_path / "client/myna-control/data/snap-channels"
    channels.parent.mkdir(parents=True)
    shutil.copy(REPO / "client/myna-control/data/snap-channels", channels)
    (tmp_path / "client/data/glib-2.0/schemas/a.gschema.xml").write_text("")
    (tmp_path / "myna-config").write_text("")
    subprocess.run(["git", "init", "-q", str(tmp_path)], check=True)  # noqa: S603, S607 - trusted local argv; approval in lint-suppressions.toml
    _suite(tmp_path, "plain")
    return tmp_path


def _suite(rig: Path, name: str, *headers: str, body: str = "exit 0") -> None:
    lines = ["#!/usr/bin/env bash", "# snapshot: rig", "# shard: 1", *headers, body]
    _executable(rig / "e2e-tests/suites" / f"{name}.sh", "\n".join(lines) + "\n")


def _run(rig: Path, *args: str, script: str = "run-suite.sh", **env: str) -> tuple[int, str, str]:
    summary = rig / "summary"
    summary.write_text("")
    keep = {k: v for k, v in os.environ.items() if not k.startswith("E2E_")}
    done = subprocess.run(  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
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


def test_the_dictation_stage_is_provisioned_for_the_first_suite_that_starts_from_it(
    rig: Path,
) -> None:
    _suite(rig, "plain")
    _executable(rig / "dev/timed.sh", f'#!/bin/sh\necho "$*" >> {rig}/provisioned\n')
    (rig / "e2e-tests/suites/dict.sh").write_text(
        "#!/usr/bin/env bash\n# snapshot: dictation\n# shard: 1\nexit 0\n"
    )
    _suites(rig, "plain")
    log = rig / "provisioned"
    assert "provision.sh" not in log.read_text() if log.exists() else True
    _suites(rig, "dict")
    assert "vm/provision.sh --release noble" in log.read_text()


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


@pytest.mark.parametrize("given", ["E2E_BUILT", "E2E_STORE"])
def test_a_suite_with_either_of_two_inputs_runs_with_one(rig: Path, given: str) -> None:
    _suite(rig, "either", "# requires: E2E_BUILT|E2E_STORE")
    rc, out, summary = _suites(rig, **{given: "1"})
    assert rc == 0, out
    assert "SKIPPED" not in summary


def test_a_suite_with_neither_of_two_inputs_is_skipped(rig: Path) -> None:
    _suite(rig, "either", "# requires: E2E_BUILT|E2E_STORE")
    rc, out, summary = _suites(rig)
    assert rc != 0, out
    assert "either` SKIPPED, E2E_BUILT|E2E_STORE is not set" in summary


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


def _parakeet_refreshes(calls: list[str]) -> int:
    return sum(c.endswith("snap refresh --channel=latest/edge/main myna-parakeet") for c in calls)


def test_suites_from_one_snapshot_share_one_set_up_copy(rig: Path) -> None:
    _suite(rig, "other")
    rc, out, calls = _lxc_calls(rig, E2E_BACKEND_CHANNEL="latest/edge/main")
    assert rc == 0, out
    copies = [c for c in calls if c.startswith("copy ")]
    assert copies[0].startswith("copy myna-e2e-gnome-noble/rig myna-e2e-gnome-noble-prep-t-rig "), (
        copies
    )
    assert [c.split()[1] for c in copies[1:]] == ["myna-e2e-gnome-noble-prep-t-rig/prepared"] * 2
    assert _parakeet_refreshes(calls) == 1
    assert "snapshot myna-e2e-gnome-noble-prep-t-rig prepared" in calls
    assert calls[-1] == "delete --force myna-e2e-gnome-noble-prep-t-rig", calls[-3:]


def test_a_lone_suite_from_a_snapshot_is_set_up_in_its_own_copy(rig: Path) -> None:
    rc, out, calls = _lxc_calls(rig, E2E_BACKEND_CHANNEL="latest/edge/main")
    assert rc == 0, out
    assert [c.split()[1] for c in calls if c.startswith("copy ")] == ["myna-e2e-gnome-noble/rig"]
    assert _parakeet_refreshes(calls) == 1


def test_a_suite_on_the_stores_myna_is_not_set_up(rig: Path) -> None:
    _suite(rig, "other")
    _suite(rig, "upgrade", "# myna: store")
    rc, out, calls = _lxc_calls(rig, E2E_BACKEND_CHANNEL="latest/edge/main")
    assert rc == 0, out
    sources = [c.split()[1] for c in calls if c.startswith("copy ")]
    # plain and other share one set-up copy; upgrade starts from the snapshot.
    assert sources == [
        "myna-e2e-gnome-noble/rig",
        "myna-e2e-gnome-noble-prep-t-rig/prepared",
        "myna-e2e-gnome-noble-prep-t-rig/prepared",
        "myna-e2e-gnome-noble/rig",
    ], sources
    assert _parakeet_refreshes(calls) == 1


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


STORE_FAILURES = [
    "unable to contact snap store",
    "net/http: request canceled (Client.Timeout exceeded)",
    "read tcp: i/o timed out",
    "read: connection reset by peer",
    "dial tcp 1.2.3.4:443: connection refused",
    "dial tcp: lookup api.snapcraft.io: no such host",
    "dial tcp: Temporary failure in name resolution",
    "local error: tls handshake failure",
    "too many requests",
    "got unexpected HTTP status code 503",
    "got unexpected HTTP status: 502",
    "Internal Server Error",
    "Bad Gateway",
    "Service Unavailable",
]


@pytest.mark.parametrize("err", STORE_FAILURES)
def test_every_way_the_store_can_fail_is_tried_again(rig: Path, err: str) -> None:
    rc, out, tries = _refresh(rig, err, 1)
    assert rc == 0, out
    assert tries > 1
    assert "failed on the store (1 of 4)" in out


def _sleeps(rig: Path) -> Path:
    log = rig / "sleeps.log"
    _executable(rig / "bin/sleep", f'#!/bin/sh\necho "$*" >> {log}\n')
    return log


def test_a_store_that_stays_down_is_given_a_minute_between_tries(rig: Path) -> None:
    sleeps = _sleeps(rig)
    log = rig / "lxc.log"
    log.write_text("")
    rc, out, _ = _suites(
        rig,
        E2E_BACKEND_CHANNEL="latest/edge/main",
        FAKE_REFRESH_ERR="unable to contact snap store",
        FAKE_REFRESH_FAILS="99",
        FAKE_REFRESH_COUNT=str(rig / "refreshes"),
        FAKE_LXC_LOG=str(log),
    )
    assert rc != 0, out
    assert sleeps.read_text().split().count("60") == 3, "between four tries, not after the last"
    calls = log.read_text().splitlines()
    tries = [i for i, c in enumerate(calls) if "snap refresh --channel" in c]
    assert len(tries) == 4
    for before, after in itertools.pairwise(tries):
        assert any("snap wait system" in c for c in calls[before:after]), "snapd idle between"


def _lxc_failing(rig: Path, pattern: str, *, times: int | None = None) -> None:
    """The fake lxc, failing the first `times` calls matching `pattern` (all of
    them by default)."""
    counter = rig / "failing.count"
    guard = (
        f'case "$*" in *"{pattern}"*)\n'
        f"  n=$(cat {counter} 2>/dev/null || echo 0); echo $((n + 1)) > {counter}\n"
        f"  [ $n -lt {times if times is not None else 10**9} ] && exit 1 ;;\nesac\n"
    )
    _executable(rig / "bin/lxc", FAKE_LXC.replace("case", guard + "case", 1))


def _copies(calls: list[str]) -> list[str]:
    return [c.split()[2] for c in calls if c.startswith("copy ")]


def _from_bare(rig: Path, *names: str) -> None:
    for name in names:
        _suite(rig, name)
        suite = rig / "e2e-tests/suites" / f"{name}.sh"
        suite.write_text(suite.read_text().replace("# snapshot: rig", "# snapshot: bare"))


def test_suites_from_the_bare_snapshot_have_nothing_to_set_up_once(rig: Path) -> None:
    _from_bare(rig, "plain", "other")
    rc, out, calls = _lxc_calls(rig, E2E_BACKEND_CHANNEL="latest/edge/main")
    assert rc == 0, out
    assert not [c for c in _copies(calls) if "-prep-" in c], calls


def test_a_suite_on_the_stores_myna_does_not_make_a_second_suite_share(rig: Path) -> None:
    _suite(rig, "upgrade", "# myna: store")
    rc, out, calls = _lxc_calls(rig, E2E_BACKEND_CHANNEL="latest/edge/main")
    assert rc == 0, out
    assert not [c for c in _copies(calls) if "-prep-" in c], calls


def test_a_suite_for_another_desktop_does_not_make_a_second_suite_share(rig: Path) -> None:
    _suite(rig, "shell", "# desktops: gnome")
    rc, out, calls = _lxc_calls(rig, E2E_BACKEND_CHANNEL="latest/edge/main", E2E_DESKTOP="kde")
    assert rc == 0, out
    assert not [c for c in _copies(calls) if "-prep-" in c], calls


def test_a_suite_skipped_for_a_missing_input_does_not_make_a_second_suite_share(
    rig: Path,
) -> None:
    _suite(rig, "needy", "# requires: E2E_NEEDED")
    rc, _out, calls = _lxc_calls(rig, E2E_BACKEND_CHANNEL="latest/edge/main")
    assert rc != 0
    assert not [c for c in _copies(calls) if "-prep-" in c], calls


def test_a_suite_on_the_stores_myna_met_first_does_not_set_the_others_up_itself(
    rig: Path,
) -> None:
    _suite(rig, "upgrade", "# myna: store")
    _suite(rig, "other")
    rc, out, calls = _lxc_calls(
        rig, "upgrade", "plain", "other", E2E_BACKEND_CHANNEL="latest/edge/main"
    )
    assert rc == 0, out
    copies = _copies(calls)
    assert copies[0] == "myna-e2e-gnome-noble-run-t", copies
    assert copies[1].endswith("-prep-t-rig"), copies


def test_the_set_up_copy_is_stopped_before_it_is_snapshotted(rig: Path) -> None:
    _suite(rig, "other")
    rc, out, calls = _lxc_calls(rig, E2E_BACKEND_CHANNEL="latest/edge/main")
    assert rc == 0, out
    prep = "myna-e2e-gnome-noble-prep-t-rig"
    stop = next(i for i, c in enumerate(calls) if c.startswith("stop") and c.endswith(prep))
    assert stop < calls.index(f"snapshot {prep} prepared")


def test_denials_while_setting_up_fail_the_run_whatever_the_suites_say(rig: Path) -> None:
    _suite(rig, "other")
    _executable(
        rig / "tests/lib/apparmor_denials.py",
        "import sys\nraise SystemExit(1 if 'prepare' in sys.argv[1] else 0)\n",
    )
    rc, out, summary = _suites(rig, E2E_BACKEND_CHANNEL="latest/edge/main")
    assert rc != 0, out
    assert "setting up `rig` FAILED on AppArmor denials" in summary
    assert "== prepare rig: AppArmor denials, or no journal; the run fails" in out


def test_a_set_up_that_left_no_journal_fails_the_run(rig: Path) -> None:
    _suite(rig, "other")
    rc, out, summary = _suites(rig, E2E_BACKEND_CHANNEL="latest/edge/main", FAKE_NO_JOURNAL="1")
    assert rc != 0, out
    assert "setting up `rig` FAILED" in summary


def test_a_clean_set_up_does_not_fail_the_run(rig: Path) -> None:
    _suite(rig, "other")
    rc, out, summary = _suites(rig, E2E_BACKEND_CHANNEL="latest/edge/main")
    assert rc == 0, out
    assert "setting up" not in summary


def test_the_stores_myna_is_not_replaced_by_the_one_under_test(rig: Path) -> None:
    _suite(rig, "upgrade", "# myna: store")
    snap = rig / "myna.snap"
    snap.write_text("")
    rc, out, calls = _lxc_calls(rig, "upgrade", E2E_MYNA_SNAP=str(snap))
    assert rc == 0, out
    assert not [c for c in calls if "myna.snap" in c], calls


def test_the_myna_under_test_is_installed_in_a_suite_that_is_not_on_the_store(rig: Path) -> None:
    snap = rig / "myna.snap"
    snap.write_text("")
    rc, out, calls = _lxc_calls(rig, E2E_MYNA_SNAP=str(snap))
    assert rc == 0, out
    assert any("snap install --dangerous /root/myna.snap" in c for c in calls), calls


def test_the_backends_channel_is_not_applied_to_a_suite_on_the_store(rig: Path) -> None:
    _suite(rig, "upgrade", "# myna: store")
    rc, out, calls = _lxc_calls(rig, "upgrade", E2E_BACKEND_CHANNEL="latest/edge/main")
    assert rc == 0, out
    assert _parakeet_refreshes(calls) == 0


def test_every_copy_reads_the_backends_off_its_cold_disk_before_the_suite(rig: Path) -> None:
    _suite(rig, "other")
    rc, out, calls = _lxc_calls(rig)
    assert rc == 0, out
    reads = [c for c in calls if "losetup" in c]
    assert len(reads) == 2, calls
    assert "backends read in " in out


def test_a_read_that_fails_goes_on_cold_and_says_so(rig: Path) -> None:
    _lxc_failing(rig, "losetup")
    rc, out, _ = _suites(rig)
    assert rc == 0, out
    assert "pre-read failed, going on cold" in out


def test_a_desktop_that_comes_up_late_is_waited_for(rig: Path) -> None:
    _lxc_failing(rig, "gdbus call", times=3)
    _sleeps(rig)
    rc, out, _ = _suites(rig)
    assert rc == 0, out
    assert re.search(r"plain: myna-e2e-gnome-noble-run\S* ready in \d+s", out)


def test_a_desktop_that_never_comes_up_fails_the_run(rig: Path) -> None:
    _lxc_failing(rig, "gdbus call")
    _sleeps(rig)
    rc, out, _ = _suites(rig)
    assert rc != 0, out
    assert "session never settled" in out


def test_no_backend_installed_means_nothing_to_refresh_seed_or_save(rig: Path) -> None:
    _lxc_failing(rig, "snap list myna-")
    rc, out, calls = _lxc_calls(rig, E2E_BACKEND_CHANNEL="latest/edge/main")
    assert rc == 0, out
    assert not [c for c in calls if "snap refresh --channel" in c or "snapd/cache" in c], calls


def test_the_time_a_set_up_took_is_recorded(rig: Path) -> None:
    _suite(rig, "other")
    record = rig / "timed.log"
    _executable(rig / "dev/timed.sh", f'#!/bin/sh\necho "$*" >> {record}\n')
    rc, out, _ = _suites(rig, E2E_BACKEND_CHANNEL="latest/edge/main")
    assert rc == 0, out
    assert re.search(r"^--record e2e prepare rig \d+ 0$", record.read_text(), re.M)


def _blob(rig: Path, cache: str, age_days: int = 0) -> Path:
    blob = rig / "e2e-tests/.run" / cache / "blob"
    blob.parent.mkdir(parents=True, exist_ok=True)
    blob.write_text("x")
    if age_days:
        old = blob.stat().st_mtime - age_days * 86400
        os.utime(blob, (old, old))
    return blob


def test_the_backends_fetched_by_an_earlier_copy_are_seeded_and_the_new_ones_kept(
    rig: Path,
) -> None:
    _blob(rig, "backend-cache")
    rc, out, calls = _lxc_calls(
        rig, E2E_BACKEND_CHANNEL="latest/edge/main", FAKE_CACHE_NAMES="blob fresh"
    )
    assert rc == 0, out
    seeded = next(i for i, c in enumerate(calls) if "file push" in c and "e2e-blobs" in c)
    refreshed = next(i for i, c in enumerate(calls) if "snap refresh --channel" in c)
    saved = [i for i, c in enumerate(calls) if "file pull" in c and "snapd/cache/" in c]
    assert seeded < refreshed < saved[0], calls
    # Only the blob the host lacks comes back, not the whole cache.
    assert len(saved) == 1, calls
    assert calls[saved[0]].split()[2].endswith("snapd/cache/fresh"), calls


def test_a_backend_blob_older_than_three_days_is_dropped_and_a_newer_one_kept(rig: Path) -> None:
    old = _blob(rig, "backend-cache", age_days=4)
    fresh = old.with_name("fresh")
    fresh.write_text("y")
    _suites(rig)
    assert not old.exists()
    assert fresh.exists()


def test_a_suite_from_bare_is_seeded_with_the_snaps_an_earlier_one_fetched(rig: Path) -> None:
    _blob(rig, "snapd-cache")
    _from_bare(rig, "plain")
    rc, out, calls = _lxc_calls(rig)
    assert rc == 0, out
    assert any("file push" in c and "e2e-blobs" in c for c in calls), calls


def test_a_suite_from_another_snapshot_is_not_seeded(rig: Path) -> None:
    _blob(rig, "snapd-cache")
    rc, out, calls = _lxc_calls(rig)
    assert rc == 0, out
    assert not any("e2e-blobs" in c for c in calls), calls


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


def _shots(rig: Path) -> Path:
    out = rig / "guest-out"
    (out / "shots" / "plain").mkdir(parents=True)
    (out / "shots" / "plain" / "01-first.png").write_text("png")
    return out


def test_each_desktop_keeps_its_own_screenshots_from_one_checkout(rig: Path) -> None:
    out = _shots(rig)
    for desktop in ("gnome", "xubuntu", "kde"):
        rc, text, _ = _run(
            rig,
            "--release",
            "noble",
            "--desktop",
            desktop,
            "--binary",
            str(rig / "myna-config"),
            "plain",
            FAKE_OUT=str(out),
        )
        assert rc == 0, text
    artifacts = rig / "e2e-tests/.run/artifacts"
    for kept in ("screenshots-noble", "screenshots-xubuntu-noble", "screenshots-kde-noble"):
        assert (artifacts / kept / "plain/01-first.png").exists(), kept


def test_ci_collects_screenshots_where_its_upload_looks(rig: Path) -> None:
    rc, text, _ = _suites(rig, "plain", FAKE_OUT=str(_shots(rig)), GITHUB_ACTIONS="true")
    assert rc == 0, text
    assert (rig / "e2e-tests/.run/artifacts/screenshots/plain/01-first.png").exists()


def test_screenshots_that_cannot_be_collected_do_not_stop_the_shard(rig: Path) -> None:
    _suite(rig, "second")
    blocked = rig / "blocked"
    blocked.write_text("a file where the folder should be")
    rc, text, _ = _suites(
        rig, "plain", "second", FAKE_OUT=str(_shots(rig)), E2E_SHOTS_DIR=str(blocked)
    )
    assert rc == 0, text
    assert "screenshots not collected" in text
    assert "== second: done rc=0" in text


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
    named = {alt for word in _header(suite, "requires") for alt in word.split("|")}
    assert used <= named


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
