"""``myna-config-deb/revision.sh``: how a deb's Debian revision is composed.

Release PPA uploads end ``~ppaN``, edge PPA uploads ``~edgeN``; an older
series' ``~<release>`` keeps it below a newer one's. The edge PPA must sort
above the previous release, below the next one, and below the release PPA's
own upload of the same tag.
"""

from __future__ import annotations

import shutil
import subprocess
from pathlib import Path

import pytest

pytestmark = pytest.mark.repo_tree

LIB = Path(__file__).resolve().parents[2] / "myna-config-deb" / "revision.sh"

if shutil.which("dpkg") is None:
    pytest.skip("dpkg is needed to compare versions", allow_module_level=True)


def _revision(base: str, release: str = "", tag: str = "", n: str = "") -> str:
    return subprocess.run(  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
        [  # noqa: S607 - trusted local argv; approval in lint-suppressions.toml
            "sh",
            "-c",
            '. "$1"; deb_revision "$2" "$3" "$4" "$5"',
            "sh",
            str(LIB),
            base,
            release,
            tag,
            n,
        ],
        check=True,
        capture_output=True,
        text=True,
    ).stdout.strip()


def _lt(a: str, b: str) -> bool:
    return subprocess.run(["dpkg", "--compare-versions", a, "lt", b]).returncode == 0  # noqa: S603, S607 - trusted local argv; approval in lint-suppressions.toml


def test_revision_forms() -> None:
    assert _revision("0ubuntu1") == "0ubuntu1"
    assert _revision("0ubuntu1", "24.04") == "0ubuntu1~24.04"
    assert _revision("0ubuntu1", "", "", "1") == "0ubuntu1~ppa1"
    assert _revision("0ubuntu1", "26.04", "", "2") == "0ubuntu1~26.04~ppa2"
    assert _revision("0ubuntu1", "24.04", "edge", "3") == "0ubuntu1~24.04~edge3"
    assert _revision("0ubuntu1", "", "edge", "") == "0ubuntu1"


@pytest.mark.parametrize("release", ["", "26.04", "24.04"])
def test_edge_of_a_tag_sorts_below_the_release_ppa_upload(release: str) -> None:
    edge = _revision("0ubuntu1", release, "edge", "9")
    ppa = _revision("0ubuntu1", release, "", "1")
    assert _lt(f"0.4.0-{edge}", f"0.4.0-{ppa}")
    assert _lt(f"0.4.0-{edge}", "0.4.0-0ubuntu1")


@pytest.mark.parametrize("release", ["", "26.04", "24.04"])
def test_edge_snapshot_sits_between_two_releases(release: str) -> None:
    previous = f"0.3.3-{_revision('0ubuntu1', release, '', '1')}"
    edge = f"0.3.3+git12.abcdef0-{_revision('0ubuntu1', release, 'edge', '1')}"
    following = f"0.3.4-{_revision('0ubuntu1', release, '', '1')}"
    assert _lt(previous, edge)
    assert _lt(edge, following)


def test_edge_rises_with_commits_and_with_retries() -> None:
    suffix = _revision("0ubuntu1", "", "edge", "1")
    assert _lt(f"0.3.3+git9.aaaaaaa-{suffix}", f"0.3.3+git10.0000000-{suffix}")
    first = _revision("0ubuntu1", "", "edge", "1")
    retry = _revision("0ubuntu1", "", "edge", "2")
    assert _lt(f"0.3.3+git9.aaaaaaa-{first}", f"0.3.3+git9.aaaaaaa-{retry}")


def test_older_series_sort_below_newer_ones() -> None:
    versions = [
        f"0.3.3+git1.abc-{_revision('0ubuntu1', r, 'edge', '1')}" for r in ("24.04", "26.04", "")
    ]
    assert _lt(versions[0], versions[1])
    assert _lt(versions[1], versions[2])
