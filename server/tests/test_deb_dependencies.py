"""The myna-config deb depends on the package of each tool Settings runs."""

from __future__ import annotations

import re
from pathlib import Path

import pytest

pytestmark = pytest.mark.repo_tree

REPO = Path(__file__).resolve().parents[2]


def _depends() -> set[str]:
    control = (REPO / "myna-config-deb" / "debian" / "control").read_text()
    stanza = control.split("Package: myna-config\n", 1)[1]
    depends = re.search(r"^Depends:(.*?)(?=^\S)", stanza, re.S | re.M)
    assert depends
    return {name.strip().split()[0] for name in re.split(r"[,|]", depends.group(1)) if name.strip()}


def test_transcribe_can_run_gst_discoverer() -> None:
    # Transcribe asks it for a file's length; Ubuntu ships it in plugins-base-apps,
    # not in gstreamer1.0-tools, and a desktop without it reads "cannot read this file".
    assert "gst-discoverer-1.0" in (REPO / "client/myna-config/src/transcribe.rs").read_text()
    assert "gstreamer1.0-plugins-base-apps" in _depends()
