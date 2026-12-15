"""``e2e-tests/tools/dictation-lib.sh``: what a failed dictation reports.

The library is sourced inside the e2e guests; here it is sourced with a fake
home and journal, so a report that lost its facts shows up before a night's
run does.
"""

from __future__ import annotations

import json
import os
import shutil
import subprocess
from pathlib import Path

import pytest

pytestmark = pytest.mark.repo_tree

LIB = Path(__file__).resolve().parents[2] / "e2e-tests" / "tools" / "dictation-lib.sh"

if shutil.which("jq") is None:
    pytest.skip("jq is needed by the dictation library", allow_module_level=True)


def _report(tmp_path: Path, since: int, entries: list[dict[str, object]] | None, journal: str):
    home = tmp_path / "home"
    if entries is not None:
        history = home / "snap/myna/common/.config/glib-2.0/settings/history.jsonl"
        history.parent.mkdir(parents=True)
        history.write_text("".join(json.dumps(e) + "\n" for e in entries))
    home.mkdir(exist_ok=True)
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    fake = bin_dir / "journalctl"
    fake.write_text(f"#!/bin/sh\necho \"$*\" > {tmp_path}/args\ncat <<'EOF'\n{journal}\nEOF\n")
    fake.chmod(0o755)
    done = subprocess.run(  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
        ["bash", "-c", f'. "{LIB}"; heard_report {since}'],  # noqa: S607 - trusted local argv; approval in lint-suppressions.toml
        capture_output=True,
        text=True,
        check=False,
        env={"HOME": str(home), "PATH": f"{bin_dir}:{os.environ['PATH']}"},
    )
    assert done.returncode == 0, done.stderr
    return done.stdout.splitlines(), (tmp_path / "args").read_text()


def _entry(time: int, heard: str = "hi", typed: str = "Hi", **more: object) -> dict[str, object]:
    return {
        "time": time,
        "heard": heard,
        "typed": typed,
        "outcome": "typed",
        "model": "tiny",
        "audio": "secret.wav",
        **more,
    }


def test_the_entries_since_the_press_are_reported_with_what_was_heard_and_typed(tmp_path):
    lines, _ = _report(tmp_path, 100, [_entry(99, "old"), _entry(100, "edge"), _entry(150)], "")
    assert lines[0].startswith("heard: ")
    entries = [json.loads(line.removeprefix("heard: ")) for line in lines[:2]]
    keys = {"heard", "typed", "outcome", "model"}
    assert entries == [
        {k: v for k, v in _entry(100, "edge").items() if k in keys},
        {k: v for k, v in _entry(150).items() if k in keys},
    ]
    assert lines[2].startswith("daemon since the press: ")


def test_with_no_entry_since_the_press_it_says_what_that_may_mean(tmp_path):
    lines, _ = _report(tmp_path, 500, [_entry(100)], "")
    assert (
        lines[0] == "heard: no record entry since the press (Keep a Record off, or nothing heard)"
    )


def test_with_no_record_at_all_it_says_the_same(tmp_path):
    lines, _ = _report(tmp_path, 500, None, "")
    assert lines[0].startswith("heard: no record entry since the press")


def test_the_daemon_is_asked_for_its_user_unit_since_the_press(tmp_path):
    _, args = _report(tmp_path, 1234, [], "")
    assert args.split() == [
        "--user",
        "-u",
        "snap.myna.myna.service",
        "--since",
        "@1234",
        "--no-pager",
        "-o",
        "cat",
    ]


@pytest.mark.parametrize(
    "line",
    [
        "inject: final(len=3)",
        "ctrl: release: stopping",
        "ctrl: capture lost",
        "ctrl: error: bad",
        "backend unreachable",
    ],
)
def test_the_lines_that_say_where_the_text_went_are_kept(tmp_path, line):
    lines, _ = _report(tmp_path, 1, [], f"noise one\n{line}\nnoise two")
    assert lines[1] == f"daemon since the press: {line}|"


def test_only_the_last_eight_lines_of_the_daemon_are_kept_joined_by_bars(tmp_path):
    journal = "\n".join(f"inject: final {n}" for n in range(12))
    lines, _ = _report(tmp_path, 1, [], journal)
    assert lines[1] == "daemon since the press: " + "".join(
        f"inject: final {n}|" for n in range(4, 12)
    )
