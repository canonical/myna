"""dev/plugin_eval*.py: the eval files parse, the scorer and the recorder hold."""

from __future__ import annotations

import os
import signal
import stat
import subprocess
import sys
import time
from pathlib import Path

import pytest

pytestmark = pytest.mark.repo_tree

REPO_ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO_ROOT / "dev"))

import plugin_eval
import plugin_eval_record

EVAL = REPO_ROOT / "text-snap/evals/punctuation/spoken-punctuation-en-GB.md"


def test_the_punctuation_set_numbers_its_cases_in_order_and_names_known_options():
    setup, cases = plugin_eval.parse(EVAL.read_text())
    assert len(cases) >= 50
    assert [c.id for c in cases] == [f"{i:02d}" for i in range(1, len(cases) + 1)]
    for case in cases:
        plugin_eval.options_for(setup, case.options)
    assert plugin_eval.options_for(setup, "+sentence")["groups"].endswith("sentence")


def test_every_command_phrase_of_the_table_is_read_in_some_case():
    setup, cases = plugin_eval.parse(EVAL.read_text())
    said = plugin_eval.phrases((EVAL.parent / setup["commands"]).read_text())
    prompts = " | ".join(c.prompt.lower() for c in cases)
    # A speech model's spelling ("semi-colon") or mishearing ("closed") of a
    # phrase is read as the phrase.
    spoken = (p.replace("closed ", "close ").replace("-", " ") for p in said)
    assert [p for p in spoken if p not in prompts] == []


def test_a_command_phrase_stands_apart_but_not_inside_another_word():
    said = ["new line", "colon"]
    assert plugin_eval.pieces("Dear Sam new line thanks", said) == [
        "Dear Sam",
        "new line",
        "thanks",
    ]
    assert plugin_eval.pieces("a colonel spoke", said) == ["a colonel spoke"]


def test_edit_distance_counts_characters_and_newlines():
    assert plugin_eval.edit_distance("kitten", "sitting") == 3
    assert plugin_eval.edit_distance("a\nb", "a b") == 1
    assert plugin_eval.edit_distance("", "ab") == 2


def test_itn_cases_are_scored_apart_from_the_step_cases():
    _, cases = plugin_eval.parse(EVAL.read_text())
    itn = [c.id for c in cases if "itn" in c.tags]
    assert itn == ["05", "28", "34", "37", "38", "39", "40"]
    rows = [
        {"id": "01", "itn": False, "exact": True, "dist": 0, "golden_len": 10},
        {"id": "05", "itn": True, "exact": False, "dist": 2, "golden_len": 10},
    ]
    step, numbers = plugin_eval.split_itn(rows)
    assert [r["id"] for r in step] == ["01"]
    assert [r["id"] for r in numbers] == ["05"]
    assert plugin_eval.summarize(step)["cer"] == 0
    assert plugin_eval.summarize(numbers)["cer"] == 0.2
    assert plugin_eval.summarize(rows)["exact"] == 1


def test_a_closing_full_stop_is_forgiven_only_after_a_word_in_the_golden():
    assert plugin_eval.score("Charles", "Charles.")["exact"]
    assert not plugin_eval.score("Charles", "Charles!")["exact"]
    assert not plugin_eval.score("Done (x).", "Done (x)")["exact"]


def test_dropping_a_group_also_leaves_the_default_list(tmp_path):
    models = tmp_path / "m" / "p" / "commands"
    models.mkdir(parents=True)
    (models / "en.conf").write_text(
        "[meta]\ndefault = layout quotes\n\n[layout]\nnew line = ~\\n\n\n[quotes]\nopen quote = x\n"
    )
    out = plugin_eval.drop_group(tmp_path / "m", "quotes", tmp_path / "out")
    text = (out / "p/commands/en.conf").read_text()
    assert "[quotes]" not in text
    assert "open quote" not in text
    assert "default = layout" in text
    assert "quotes" not in text
    assert "new line" in text


def test_recording_keeps_a_take_and_redo_replaces_it(tmp_path, monkeypatch):
    bin_ = tmp_path / "bin"
    bin_.mkdir()
    stub = bin_ / "pw-record"
    stub.write_text('#!/bin/sh\nfor a; do f=$a; done\necho "$$" >> "$f"\nexec sleep 30\n')
    stub.chmod(stub.stat().st_mode | stat.S_IEXEC)
    monkeypatch.setenv("PATH", f"{bin_}:/usr/bin:/bin")
    keys = iter(["", "", "r", "", "", ""])

    def key(_prompt=""):
        time.sleep(0.3)
        return next(keys)

    monkeypatch.setattr("builtins.input", key)
    case = plugin_eval.Case("07", ["colon"], "default", "a colon b", "a: b")
    out = tmp_path / "audio"
    plugin_eval_record.session([case], out, redo=False)
    assert (out / "07.wav").read_text().count("\n") == 1
    assert next(keys, "end") == "end"
    assert not list(out.glob("*.part.wav"))


def test_a_take_with_no_audio_is_not_kept(tmp_path, monkeypatch):
    bin_ = tmp_path / "bin"
    bin_.mkdir()
    stub = bin_ / "pw-record"
    stub.write_text("#!/bin/sh\nexec sleep 30\n")
    stub.chmod(stub.stat().st_mode | stat.S_IEXEC)
    monkeypatch.setenv("PATH", f"{bin_}:/usr/bin:/bin")
    monkeypatch.setattr("builtins.input", lambda _prompt="": "")
    assert plugin_eval_record.take(tmp_path / "01.wav") is False
    assert not (tmp_path / "01.wav").exists()


def _alive(pid: int) -> bool:
    try:
        return Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()[0] != "Z"
    except (FileNotFoundError, ProcessLookupError):  # the latter: reaped mid-read
        return False


def _wait_for(done, seconds: float = 10.0) -> bool:
    deadline = time.monotonic() + seconds
    while not done():
        if time.monotonic() > deadline:
            return False
        time.sleep(0.02)
    return True


@pytest.mark.parametrize("sig", [signal.SIGTERM, signal.SIGKILL])
def test_a_killed_eval_takes_its_text_provider_with_it(tmp_path: Path, sig: int) -> None:
    """A killed run never reaches its `finally`; the provider outlived it."""
    pidfile = tmp_path / "provider.pid"
    provider = tmp_path / "provider"
    provider.write_text(f'#!/bin/sh\necho $$ > {pidfile}\ntouch "$2"\nexec sleep 60\n')
    provider.chmod(provider.stat().st_mode | stat.S_IXUSR)
    harness = subprocess.Popen(  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
        [
            sys.executable,
            "-c",
            "import sys, time, plugin_eval; from pathlib import Path;"
            "plugin_eval.start_provider(sys.argv[1], Path('m'), Path(sys.argv[2]));"
            "print('up', flush=True); time.sleep(60)",
            str(provider),
            str(tmp_path / "text.sock"),
        ],
        env={**os.environ, "PYTHONPATH": str(REPO_ROOT / "dev")},
        stdout=subprocess.PIPE,
    )
    try:
        assert harness.stdout is not None
        assert harness.stdout.readline() == b"up\n"
        pid = int(pidfile.read_text())
        harness.send_signal(sig)
        harness.wait()
        gone = _wait_for(lambda: not _alive(pid))
        if not gone:
            os.kill(pid, signal.SIGKILL)
        assert gone, "the text provider outlived the eval"
    finally:
        harness.kill()
        harness.wait()
