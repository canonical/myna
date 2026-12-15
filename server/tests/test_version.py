"""``dev/version.sh``: the version of everything built from a checkout.

``0+git.<sha>`` with no annotated tag behind HEAD, ``<X.Y.Z>+git<n>.<sha>``
past a ``v<X.Y.Z>`` tag, the bare ``X.Y.Z`` on it, and ``-dirty`` when the
paths a build packs differ from HEAD (never, given no paths).
"""

from __future__ import annotations

import os
import shutil
import subprocess
from pathlib import Path

import pytest

pytestmark = pytest.mark.repo_tree

SCRIPT = Path(__file__).resolve().parents[2] / "dev" / "version.sh"

GIT_ENV = {
    **os.environ,
    "GIT_CONFIG_GLOBAL": os.devnull,
    "GIT_CONFIG_NOSYSTEM": "1",
    "GIT_AUTHOR_NAME": "t",
    "GIT_AUTHOR_EMAIL": "t@example.com",
    "GIT_COMMITTER_NAME": "t",
    "GIT_COMMITTER_EMAIL": "t@example.com",
}


def _git(repo: Path, *args: str) -> str:
    return subprocess.run(  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
        ["git", "-C", str(repo), *args],  # noqa: S607 - trusted local argv; approval in lint-suppressions.toml
        env=GIT_ENV,
        check=True,
        capture_output=True,
        text=True,
    ).stdout.strip()


def _commit(repo: Path, path: str, content: str) -> str:
    (repo / path).parent.mkdir(parents=True, exist_ok=True)
    (repo / path).write_text(content, encoding="utf-8")
    _git(repo, "add", "-A")
    _git(repo, "commit", "-q", "-m", path)
    return _git(repo, "rev-parse", "--short", "HEAD")


@pytest.fixture
def repo(tmp_path: Path) -> Path:
    (tmp_path / "dev").mkdir()
    shutil.copy2(SCRIPT, tmp_path / "dev" / "version.sh")
    _git(tmp_path, "init", "-q")
    return tmp_path


def _version(repo: Path, *paths: str) -> str:
    return subprocess.run(  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
        [str(repo / "dev" / "version.sh"), *paths],
        cwd="/",
        env=GIT_ENV,
        check=True,
        capture_output=True,
        text=True,
    ).stdout.strip()


def test_untagged_history_is_zero_plus_git_sha(repo: Path) -> None:
    sha = _commit(repo, "client/a", "1")
    assert _version(repo, "client") == f"0+git.{sha}"


def test_lightweight_tags_are_ignored(repo: Path) -> None:
    sha = _commit(repo, "client/a", "1")
    _git(repo, "tag", "backup")
    assert _version(repo, "client") == f"0+git.{sha}"


def test_non_release_annotated_tags_are_ignored(repo: Path) -> None:
    sha1 = _commit(repo, "client/a", "1")
    _git(repo, "tag", "-a", "fleurs-smoke-v1", "-m", "corpus")
    _git(repo, "tag", "-a", "vnext", "-m", "not a version")
    assert _version(repo, "client") == f"0+git.{sha1}"

    _git(repo, "tag", "-a", "v0.1.0", "-m", "v0.1.0")
    sha2 = _commit(repo, "client/a", "2")
    _git(repo, "tag", "-a", "fleurs-smoke-v2", "-m", "corpus")
    assert _version(repo, "client") == f"0.1.0+git1.{sha2}"


def test_on_an_annotated_tag_is_the_tag(repo: Path) -> None:
    _commit(repo, "client/a", "1")
    _git(repo, "tag", "-a", "v0.1.0", "-m", "v0.1.0")
    assert _version(repo, "client") == "0.1.0"


def test_past_an_annotated_tag_counts_commits(repo: Path) -> None:
    _commit(repo, "client/a", "1")
    _git(repo, "tag", "-a", "v0.1.0", "-m", "v0.1.0")
    _commit(repo, "client/a", "2")
    sha = _commit(repo, "client/a", "3")
    assert _version(repo, "client") == f"0.1.0+git2.{sha}"


def test_dirty_only_for_the_packed_paths(repo: Path) -> None:
    _commit(repo, "client/a", "1")
    sha = _commit(repo, "server/b", "1")
    (repo / "server" / "b").write_text("2", encoding="utf-8")
    assert _version(repo, "client") == f"0+git.{sha}"
    (repo / "client" / "a").write_text("2", encoding="utf-8")
    assert _version(repo, "client") == f"0+git.{sha}-dirty"


def test_without_paths_dirty_is_not_reported(repo: Path) -> None:
    sha = _commit(repo, "client/a", "1")
    (repo / "client" / "a").write_text("2", encoding="utf-8")
    assert _version(repo) == f"0+git.{sha}"


def _strict(repo: Path) -> subprocess.CompletedProcess[str]:
    return subprocess.run(  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
        [str(repo / "dev" / "version.sh")],
        cwd="/",
        env={**GIT_ENV, "MYNA_VERSION_STRICT": "1"},
        capture_output=True,
        text=True,
    )


def test_strict_refuses_a_shallow_clone(
    repo: Path, tmp_path_factory: pytest.TempPathFactory
) -> None:
    _commit(repo, "client/a", "1")
    _git(repo, "tag", "-a", "v0.1.0", "-m", "v0.1.0")
    _commit(repo, "client/a", "2")
    shallow = tmp_path_factory.mktemp("shallow") / "repo"
    _git(repo, "clone", "-q", "--depth", "1", f"file://{repo}", str(shallow))
    result = _strict(shallow)
    assert result.returncode == 1, result.stdout
    assert result.stderr.count("\n") == 1
    assert "fetch-depth: 0" in result.stderr


def test_strict_takes_a_counted_version_or_a_repo_without_tags(repo: Path) -> None:
    sha = _commit(repo, "client/a", "1")
    assert _strict(repo).stdout.strip() == f"0+git.{sha}"
    _git(repo, "tag", "-a", "v0.1.0", "-m", "v0.1.0")
    sha = _commit(repo, "client/a", "2")
    assert _strict(repo).stdout.strip() == f"0.1.0+git1.{sha}"


def test_strict_refuses_tags_not_behind_head(repo: Path) -> None:
    _commit(repo, "client/a", "1")
    _git(repo, "tag", "-a", "v0.1.0", "-m", "v0.1.0")
    _git(repo, "checkout", "-q", "--orphan", "other")
    _commit(repo, "client/b", "1")
    assert _strict(repo).returncode == 1
