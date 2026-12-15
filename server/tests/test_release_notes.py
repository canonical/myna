"""``dev/release-notes.sh``: the draft starts at the last release tag."""

from __future__ import annotations

import os
import shutil
import subprocess
from pathlib import Path

import pytest

pytestmark = pytest.mark.repo_tree

SCRIPT = Path(__file__).resolve().parents[2] / "dev" / "release-notes.sh"

GIT_ENV = {
    **os.environ,
    "GIT_CONFIG_GLOBAL": os.devnull,
    "GIT_CONFIG_NOSYSTEM": "1",
    "GIT_AUTHOR_NAME": "t",
    "GIT_AUTHOR_EMAIL": "t@example.com",
    "GIT_COMMITTER_NAME": "t",
    "GIT_COMMITTER_EMAIL": "t@example.com",
}


def test_a_tag_that_is_not_a_release_is_not_the_last_release(tmp_path: Path) -> None:
    def git(*args: str) -> None:
        subprocess.run(["git", "-C", str(tmp_path), *args], env=GIT_ENV, check=True)  # noqa: S603, S607 - trusted local argv; approval in lint-suppressions.toml

    (tmp_path / "dev").mkdir()
    shutil.copy(SCRIPT, tmp_path / "dev")
    git("init", "-q")
    git("add", "-A")
    git("commit", "-q", "-m", "chore: start")
    git("tag", "-a", "v0.2.0", "-m", "v0.2.0")
    git("commit", "-q", "--allow-empty", "-m", "fix(config): turn the extension on")
    git("tag", "-a", "keep/before-rebase", "-m", "not a release")

    notes = subprocess.run(  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
        [str(tmp_path / "dev" / "release-notes.sh")],
        env=GIT_ENV,
        check=True,
        capture_output=True,
        text=True,
    ).stdout

    assert notes.startswith("Changes since v0.2.0\n")
    assert "- config: turn the extension on" in notes
