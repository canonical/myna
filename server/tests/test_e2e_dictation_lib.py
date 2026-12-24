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


CHOOSER = r"""
export HOME=$1 XDG_CURRENT_DESKTOP=$3
mkdir -p "$HOME/myna-shot/out"
. "$2"
session_env() { :; }
sleep() { :; }
key() { echo "$1" >> "$HOME/keys"; }
chooser_open_type "$4"
chooser_open_confirm
"""


def keys(tmp_path: Path, desktop: str, path: str = "/a.wav") -> list[str]:
    subprocess.run(  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
        ["bash", "-c", CHOOSER, "driver", str(tmp_path), str(LIB), desktop, path],  # noqa: S607 - trusted local argv; approval in lint-suppressions.toml
        check=True,
        timeout=60,
    )
    return (tmp_path / "keys").read_text().split()


@pytest.mark.parametrize("desktop", ["GNOME", "KDE", "ubuntu:GNOME"])
def test_an_open_chooser_gets_a_second_enter_where_the_first_only_selects(
    tmp_path: Path, desktop: str
) -> None:
    assert keys(tmp_path, desktop) == [
        "ctrl+l",
        "slash",
        "a",
        "dot",
        "w",
        "a",
        "v",
        "enter",
        "enter",
    ]


def test_xfces_open_chooser_gets_one_enter(tmp_path: Path) -> None:
    pressed = keys(tmp_path, "XFCE")
    assert pressed[0] == "ctrl+l"
    assert pressed[-1] == "enter"
    assert pressed.count("enter") == 1


def bash(script: str, *args: str) -> str:
    out = subprocess.run(  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
        ["bash", "-c", script, "driver", *args],  # noqa: S607 - trusted local argv; approval in lint-suppressions.toml
        capture_output=True,
        text=True,
        check=False,
        timeout=60,
    )
    return out.stdout


QUIET = r"""
export HOME=$1
out=$HOME/myna-shot/out
mkdir -p "$out"
. "$2"
log=$out/orca.log
say() { printf '13:14:%s - SPEECH OUTPUT: %s \n' "$(date +%S.%N | cut -c1-9)" "'$1'" >> "$log"; }
: > "$log"
say 'previous'
say tab
(sleep 0.3; say 'List with 1 item'; say 'Past Dictations.'; sleep "$3"; say 'Not kept.') &
t0=$EPOCHREALTIME
orca_quiet
t1=$EPOCHREALTIME
echo "waited=$(( (${t1/./} - ${t0/./}) / 1000 ))"
grep -c "SPEECH OUTPUT" "$log" | sed 's/^/spoken=/'
wait
"""

SILENT = r"""
export HOME=$1
mkdir -p "$HOME/myna-shot/out"
. "$2"
printf "13:14:01.0 - SPEECH OUTPUT: 'escape' \n" > "$HOME/myna-shot/out/orca.log"
t0=$EPOCHREALTIME
orca_quiet
t1=$EPOCHREALTIME
echo "waited=$(( (${t1/./} - ${t0/./}) / 1000 ))"
"""

COPIER = r"""
export HOME=$1
mkdir -p "$HOME/myna-shot/out"
. "$2"
log=$HOME/myna-shot/out/orca.log
pty=$(orca_log_pty "$log")
python3 -c "
import sys, time
f = open(sys.argv[1], 'w')
f.write('first line\n')
f.flush()
time.sleep(1.5)
" "$pty" &
sleep 0.8
cat "$log"
wait
orca_log_stop
pgrep -f '[p]ty.openpty' >/dev/null && echo still-running || echo copier-ended
"""


def waited(out: str) -> dict[str, int]:
    return {k: int(v) for k, v in (w.split("=") for w in out.split() if "=" in w)}


def test_the_wait_holds_for_the_words_the_key_brought_after_a_silent_gap(tmp_path: Path) -> None:
    # The name is spoken 0.3 s after the echo and its description with it:
    # both come before the wait ends, and the wait then lasts 400 ms more.
    got = waited(bash(QUIET, str(tmp_path), str(LIB), "0.25"))
    assert got["spoken"] == 5
    assert got["waited"] >= 300 + 400


def test_a_key_that_brings_no_words_ends_the_wait_after_its_echo(tmp_path: Path) -> None:
    assert 2900 <= waited(bash(SILENT, str(tmp_path), str(LIB)))["waited"] <= 4500


def test_the_log_copier_gives_a_line_as_soon_as_orca_writes_it(tmp_path: Path) -> None:
    assert bash(COPIER, str(tmp_path), str(LIB)).split() == ["first", "line", "copier-ended"]
