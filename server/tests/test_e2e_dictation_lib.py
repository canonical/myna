"""``dictation_await_recording`` of the E2E dictation helpers.

A model loading cold keeps the daemon in ``loading`` while capture runs; a
lost graph cycle ends the dictation before it ever reads ``recording``. The
helper presses once more then, and only then. Driven with a scripted State.
"""

from __future__ import annotations

import subprocess
from pathlib import Path

import pytest

pytestmark = pytest.mark.repo_tree

LIB = Path(__file__).resolve().parents[2] / "e2e-tests" / "tools" / "dictation-lib.sh"

DRIVER = r"""
export HOME=$1
mkdir -p "$HOME/myna-shot/out"
. "$2"
states=($3)
echo 0 > "$HOME/i"
dictation_prop() {
    local i
    case $1 in
        State)
            i=$(<"$HOME/i")
            printf '%s\n' "${states[$i]}"
            [ "$i" -lt $((${#states[@]} - 1)) ] && echo $((i + 1)) > "$HOME/i"
            true ;;
        LastError) echo 'some audio was lost' ;;
    esac
}
dictation_toggle() { echo toggled >> "$HOME/toggles"; }
dictation_await_recording 2 'echo hooked >> "$HOME/hooks"'
echo "rc=$?"
"""


def run(tmp_path: Path, *states: str) -> tuple[int, int, int, str]:
    out = subprocess.run(  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
        ["bash", "-c", DRIVER, "driver", str(tmp_path), str(LIB), " ".join(states)],  # noqa: S607 - trusted local argv; approval in lint-suppressions.toml
        capture_output=True,
        text=True,
        check=False,
        timeout=60,
    )

    def count(name: str) -> int:
        file = tmp_path / name
        return len(file.read_text().split()) if file.exists() else 0

    rc = int(out.stdout.rsplit("rc=", 1)[1])
    log = tmp_path / "myna-shot" / "out" / "press-retries.log"
    return rc, count("toggles"), count("hooks"), log.read_text() if log.exists() else ""


def test_a_press_that_reaches_recording_is_not_repeated(tmp_path: Path) -> None:
    assert run(tmp_path, "loading", "loading", "recording") == (0, 0, 0, "")


def test_a_dictation_ended_in_the_load_is_pressed_again_once(tmp_path: Path) -> None:
    rc, toggles, hooks, log = run(
        tmp_path, "loading", "finalizing", "error", "idle", "loading", "recording"
    )
    assert (rc, toggles, hooks) == (0, 1, 1)
    assert "ended before recording (finalizing: some audio was lost)" in log


def test_a_dictation_ended_twice_fails(tmp_path: Path) -> None:
    rc, toggles, *_ = run(tmp_path, "loading", "finalizing", "idle", "loading", "finalizing")
    assert (rc, toggles) == (1, 1)


def test_a_dictation_still_loading_at_the_deadline_is_never_pressed_again(
    tmp_path: Path,
) -> None:
    rc, toggles, hooks, _ = run(tmp_path, "loading")
    assert (rc, toggles, hooks) == (1, 0, 0)
