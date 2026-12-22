"""dev/charlie_evals.py: cases added from a past dictation or a WAV, judged
against their golden text, with expected failures that flip loudly."""

from __future__ import annotations

import json
import sys
import wave
from pathlib import Path

import pytest

pytestmark = pytest.mark.repo_tree

REPO_ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO_ROOT / "dev"))

import charlie_evals
from myna.testbed import load_manifest

GOLDEN = "Myna is a speech to text application."


def wav(path: Path, seconds: float = 0.5) -> Path:
    path.parent.mkdir(parents=True, exist_ok=True)
    with wave.open(str(path), "wb") as w:
        w.setnchannels(1)
        w.setsampwidth(2)
        w.setframerate(16000)
        w.writeframes(b"\1\0" * int(16000 * seconds))
    return path


@pytest.fixture
def settings(tmp_path: Path) -> Path:
    """A Myna settings directory as the snap keeps it: keyfile, history, audio."""
    root = tmp_path / "settings"
    wav(root / "history-audio" / "1797003850.wav", 1.0)
    (root / "history.jsonl").write_text(
        json.dumps(
            {
                "time": 1797003850,
                "heard": "Minya is a speech to text application.",
                "typed": "Minya is a speech to text application.",
                "language": "hu",
                "model": "myna-parakeet",
                "audio": "1797003850.wav",
            }
        )
        + "\n"
    )
    (root / "keyfile").write_text(
        "[com/canonical/myna/dictation]\nspeech-model='myna-parakeet'\n"
        "vocabulary=['Myna', 'Pipewire']\n"
    )
    return root


def test_a_past_dictation_becomes_a_case_with_what_was_in_force(tmp_path, settings):
    blob = tmp_path / "blob"
    case = charlie_evals.add(
        blob, "1797003850", GOLDEN, settings=settings, note="reads Minya", language="en"
    )
    (clip,) = load_manifest(blob / "manifest.json")
    assert clip.id == case["id"]
    assert clip.text == GOLDEN
    assert clip.language == "en"
    assert clip.keywords == ("Myna", "Pipewire")
    assert clip.note == "reads Minya"
    assert clip.recorded == "2026-12-11"
    assert clip.source == "history:1797003850 myna-parakeet"
    assert clip.path.parent == (blob / "audio").resolve()
    assert clip.path.read_bytes() == (settings / "history-audio/1797003850.wav").read_bytes()
    assert clip.duration_seconds == pytest.approx(1.0)


def test_a_past_dictation_keeps_its_session_language_unless_told(tmp_path, settings):
    blob = tmp_path / "blob"
    charlie_evals.add(blob, "1797003850.wav", GOLDEN, settings=settings)
    (clip,) = load_manifest(blob / "manifest.json")
    assert clip.language == "hu"


def test_any_wav_becomes_a_case(tmp_path, settings):
    blob = tmp_path / "blob"
    source = wav(tmp_path / "elsewhere" / "take.wav")
    charlie_evals.add(
        blob, str(source), "Hello PipeWire.", settings=settings, vocabulary=["PipeWire"]
    )
    charlie_evals.add(blob, str(source), "Hello again.", settings=settings, case_id="again")
    first, second = load_manifest(blob / "manifest.json")
    assert first.language == "en"
    assert first.keywords == ("PipeWire",)
    assert second.id == "again"
    assert second.keywords == ("Myna", "Pipewire")


def test_a_case_id_is_never_reused(tmp_path, settings):
    blob = tmp_path / "blob"
    charlie_evals.add(blob, "1797003850", GOLDEN, settings=settings, case_id="minya")
    with pytest.raises(SystemExit, match="minya"):
        charlie_evals.add(blob, "1797003850", GOLDEN, settings=settings, case_id="minya")


def test_an_unknown_dictation_is_refused(tmp_path, settings):
    with pytest.raises(SystemExit, match="1797000000"):
        charlie_evals.add(tmp_path / "blob", "1797000000", GOLDEN, settings=settings)


def test_vocabulary_reads_the_keyfile_list():
    assert charlie_evals.parse_vocabulary("vocabulary=['Myna', \"Charles' box\"]\n") == [
        "Myna",
        "Charles' box",
    ]
    assert charlie_evals.parse_vocabulary("vocabulary=@as []\n") == []
    assert charlie_evals.parse_vocabulary("[x]\nother=1\n") == []


def test_judging_ignores_punctuation_and_case_but_not_vocabulary_as_written():
    keywords = ("Myna", "Pipewire")
    assert charlie_evals.judge(GOLDEN, "Myna is a speech-to-text application", keywords) is None
    assert charlie_evals.judge(GOLDEN, "Minya is a speech to text application.", keywords) == (
        "-Myna +Minya"
    )
    assert "Myna" in charlie_evals.judge(GOLDEN, "myna is a speech to text application.", keywords)


def outcome(text=None, error=None):
    return charlie_evals.Outcome(text=text, error=error)


def test_the_report_names_each_verdict_and_totals_per_backend(capsys):
    cases = [
        {"id": "first", "text": GOLDEN, "keywords": ["Myna"]},
        {"id": "minya", "text": GOLDEN, "keywords": ["Myna"]},
    ]
    marks = {"minya": {"myna-parakeet": "reads Minya"}}
    results = {
        ("first", "myna-parakeet"): outcome(GOLDEN),
        ("minya", "myna-parakeet"): outcome("Minya is a speech to text application."),
        ("first", "myna-whisper"): outcome("Mina is a speech to text application."),
        ("minya", "myna-whisper"): outcome(error="internal: boom"),
    }
    assert charlie_evals.report(cases, marks, results) == 1
    out = capsys.readouterr().out
    assert "PASS   first  myna-parakeet" in out
    assert "XFAIL  minya  myna-parakeet  (reads Minya)" in out
    assert "FAIL   first  myna-whisper" in out
    assert "-Myna +Mina" in out
    assert "ERROR  minya  myna-whisper" in out
    assert "myna-parakeet: 1 pass, 0 fail, 1 xfail, 0 xpass, 0 error" in out
    assert "myna-whisper: 0 pass, 1 fail, 0 xfail, 0 xpass, 1 error" in out


def test_known_failures_do_not_fail_the_run():
    cases = [{"id": "minya", "text": GOLDEN, "keywords": ["Myna"]}]
    marks = {"minya": {"myna-parakeet": "reads Minya"}}
    results = {("minya", "myna-parakeet"): outcome("Minya is a speech to text application.")}
    assert charlie_evals.report(cases, marks, results) == 0


def test_a_known_failure_that_passes_flips_loudly(capsys):
    cases = [{"id": "minya", "text": GOLDEN, "keywords": ["Myna"]}]
    marks = {"minya": {"myna-parakeet": "reads Minya"}}
    results = {("minya", "myna-parakeet"): outcome(GOLDEN)}
    assert charlie_evals.report(cases, marks, results) == 1
    out = capsys.readouterr().out
    assert "XPASS  minya  myna-parakeet" in out
    assert "unmark minya myna-parakeet" in out


def test_marks_are_added_and_removed(tmp_path, settings):
    blob = tmp_path / "blob"
    charlie_evals.add(
        blob,
        "1797003850",
        GOLDEN,
        settings=settings,
        case_id="minya",
        expect_fail={"myna-parakeet": "reads Minya"},
    )
    assert charlie_evals.marks(blob) == {"minya": {"myna-parakeet": "reads Minya"}}
    charlie_evals.mark(blob, "minya", "myna-whisper", "reads Mina")
    charlie_evals.unmark(blob, "minya", "myna-parakeet")
    assert charlie_evals.marks(blob) == {"minya": {"myna-whisper": "reads Mina"}}
    with pytest.raises(SystemExit, match="nope"):
        charlie_evals.mark(blob, "nope", "myna-whisper", "x")
    # Marks are not the corpus: they never change its identity.
    load_manifest(blob / "manifest.json")


def test_no_corpus_is_a_loud_skip_not_a_pass(tmp_path, capsys):
    assert charlie_evals.main(["run"], blob=tmp_path / "absent") == 0
    assert "charlie-evals: SKIPPED" in capsys.readouterr().out


def test_speech_providers_are_found_beside_text_and_voice_ones(tmp_path):
    for snap, env in {
        "myna-parakeet": "UNIX_SOCKET=myna.sock\n",
        "myna-text": "UNIX_SOCKET=text.sock\nROLE=text\n",
        "gemma4": "SNAP_NAME=gemma4\n",
    }.items():
        share = tmp_path / snap / "common/share/provider"
        share.mkdir(parents=True)
        (share / "provider.env").write_text(env)
    assert charlie_evals.backends(tmp_path) == {
        "myna-parakeet": tmp_path / "myna-parakeet/common/share/provider/myna.sock"
    }


class FakeClient:
    """A backend that types GOLDEN when given the vocabulary, else "Minya"."""

    def __init__(self, takes_keywords: bool) -> None:
        self.takes_keywords = takes_keywords

    async def capabilities(self):
        from myna.core.capabilities import Capabilities

        return Capabilities(keywords=self.takes_keywords)


def test_vocabulary_goes_only_to_a_backend_that_takes_it(tmp_path, settings, monkeypatch):
    blob = tmp_path / "blob"
    charlie_evals.add(blob, "1797003850", GOLDEN, settings=settings, case_id="minya")
    (clip,) = load_manifest(blob / "manifest.json")
    sent = []

    async def harness_run(self, *, client, candidate, source, config, **_):
        sent.append(config.keywords)
        raise RuntimeError("stop here")

    monkeypatch.setattr("myna.testbed.Harness.run", harness_run)
    for takes in (True, False):
        client = FakeClient(takes)
        monkeypatch.setattr("myna.core.WsUnixClient", lambda _socket, c=client: c)
        outcome = charlie_evals.asyncio.run(charlie_evals._transcribe(tmp_path / "s", clip))
        assert outcome.error == "RuntimeError: stop here"
    assert sent == [("Myna", "Pipewire"), ()]


def test_a_backend_that_does_not_serve_the_language_is_skipped_not_failed(
    tmp_path, settings, capsys
):
    blob = tmp_path / "blob"
    charlie_evals.add(blob, "1797003850", GOLDEN, settings=settings, case_id="minya")
    (clip,) = load_manifest(blob / "manifest.json")

    class Hindi(FakeClient):
        async def capabilities(self):
            from myna.core.capabilities import Capabilities

            return Capabilities(languages=("hi", "ur"))

    import pytest

    with pytest.MonkeyPatch.context() as mp:
        mp.setattr("myna.core.WsUnixClient", lambda _socket: Hindi(False))
        outcome = charlie_evals.asyncio.run(charlie_evals._transcribe(tmp_path / "s", clip))
    assert outcome.skipped
    assert not outcome.error
    code = charlie_evals.report(
        [{"id": "minya", "text": GOLDEN}], {}, {("minya", "myna-indicconformer"): outcome}
    )
    assert code == 0
    assert "SKIP" in capsys.readouterr().out
    assert charlie_evals.covers(("*",), "en")
    assert charlie_evals.covers(("en-GB",), "en")
    assert not charlie_evals.covers(("hi",), "en")


def test_typed_text_from_the_desktop_is_scored_the_same_way(tmp_path, settings, capsys):
    blob = tmp_path / "blob"
    charlie_evals.add(blob, "1797003850", GOLDEN, settings=settings, case_id="minya")
    typed = tmp_path / "typed.json"
    typed.write_text(json.dumps({"minya": {"myna-parakeet": GOLDEN}}))
    assert charlie_evals.main(["score", str(typed)], blob=blob) == 0
    assert "PASS   minya  myna-parakeet" in capsys.readouterr().out


def test_a_case_missing_from_the_typed_text_is_an_error_not_a_pass(tmp_path, settings, capsys):
    blob = tmp_path / "blob"
    charlie_evals.add(blob, "1797003850", GOLDEN, settings=settings, case_id="minya")
    charlie_evals.add(blob, "1797003850", GOLDEN, settings=settings, case_id="minor")
    typed = tmp_path / "typed.json"
    typed.write_text(json.dumps({"minya": {"myna-parakeet": GOLDEN}}))
    assert charlie_evals.main(["score", str(typed)], blob=blob) == 1
    assert "ERROR  minor  myna-parakeet" in capsys.readouterr().out
