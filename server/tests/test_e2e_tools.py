"""The unit tests of ``e2e-tests/tools`` run in the merge bar.

They are plain scripts, run by ``e2e.yml`` on nights and nowhere else: a
change to ``inconclusive.py`` or the shot driver went green in ``make test``
whatever it broke.
"""

from __future__ import annotations

import subprocess
import sys
from pathlib import Path

import pytest

pytestmark = pytest.mark.repo_tree

TOOLS = Path(__file__).resolve().parents[2] / "e2e-tests" / "tools"


@pytest.mark.parametrize("script", sorted(TOOLS.glob("test_*.py")), ids=lambda p: p.stem)
def test_the_tools_tests_pass(script: Path) -> None:
    done = subprocess.run(  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
        [sys.executable, "-I", str(script)], capture_output=True, text=True, check=False
    )
    assert done.returncode == 0, done.stdout + done.stderr
