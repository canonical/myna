"""dev/accuracy.py: which backends it scores, and what a breach tells the reader."""

from __future__ import annotations

import json
import stat
import sys
from pathlib import Path

import pytest

pytestmark = pytest.mark.repo_tree

REPO_ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO_ROOT / "dev"))

import accuracy  # noqa: E402

STATUS = "engine: cpu\nservices:\n    server: active\nmodel:\n    name: tiny\n"


def _script(path: Path, body: str) -> Path:
    path.write_text("#!/bin/sh\n" + body)
    path.chmod(path.stat().st_mode | stat.S_IXUSR)
    return path


def _snap(root: Path, bin_dir: Path, name: str, *, streaming: str = "false") -> None:
    sock = root / name / "common/share/provider/myna.sock"
    sock.parent.mkdir(parents=True)
    sock.touch()
    cli = name.removeprefix("myna-")
    (bin_dir / f"{name}.status").write_text(STATUS)
    _script(
        bin_dir / f"{name}.{cli}",
        f'case "$1" in status) cat {bin_dir}/{name}.status;; get) echo {streaming};; esac\n',
    )


def _clip(language: str, clip: str, error: float, *, cold: bool = False) -> dict[str, object]:
    return {
        "label": "myna-fake/cpu/tiny/batch",
        "language": language,
        "clip": clip,
        "cold": cold,
        "wer": error,
        "cer": error,
        "transcript": f"heard {clip}",
        "reference": f"said {clip}",
    }


def test_a_backend_reports_what_it_serves_and_in_which_mode(tmp_path, monkeypatch):
    _snap(tmp_path / "var", tmp_path, "myna-fake", streaming="true")
    monkeypatch.setenv("PATH", f"{tmp_path}:/usr/bin:/bin")
    backend = accuracy.Backend("myna-fake", tmp_path / "var")

    assert backend.probe()
    assert backend.label == "myna-fake/cpu/tiny/streaming"


def test_a_snap_without_a_socket_is_not_installed(tmp_path):
    assert not accuracy.Backend("myna-fake", tmp_path).probe()


def test_the_worst_clips_come_worst_first_and_skip_the_cold_one(tmp_path):
    results = tmp_path / "r.jsonl"
    rows = [
        _clip("en", "a", 0.1),
        _clip("en", "b", 0.9),
        _clip("en", "c", 0.5),
        _clip("en", "d", 0.3),
        _clip("en", "cold", 1.0, cold=True),
        _clip("de", "x", 1.0),
    ]
    results.write_text("\n".join(json.dumps(r) for r in rows))

    worst = accuracy.worst_clips(results, "myna-fake/cpu/tiny/batch", "en")

    assert [line.split()[0] for line in worst] == ["b", "c", "d"]
    assert "heard 'heard b'" in worst[0] and "expected 'said b'" in worst[0]


def test_a_breach_names_the_row_the_language_and_exits_one(tmp_path, monkeypatch, capsys):
    _snap(tmp_path / "var", tmp_path, "myna-fake")
    ceilings = tmp_path / "ceilings.yaml"
    ceilings.write_text(
        "myna-fake: {tiny: {en: 5}}\nmyna-absent: {tiny: {en: 5}}\nmyna-other: {big: {en: 5}}\n"
    )
    _snap(tmp_path / "var", tmp_path, "myna-other")
    rows = tmp_path / "rows.jsonl"
    rows.write_text(json.dumps(_clip("en", "bad-clip", 0.4)))
    bench = _script(
        tmp_path / "bench",
        f'case "$1" in\n'
        f'  summarize) echo "  myna-fake/cpu/tiny/batch en: WER 40.0% > 5%"; exit 1;;\n'
        f'  bench) cat {rows} >> "$(echo "$@" | sed "s/.*--out //;s/ .*//")";;\n'
        f"esac\n",
    )
    monkeypatch.setenv("PATH", f"{tmp_path}:/usr/bin:/bin")
    monkeypatch.setattr(
        sys,
        "argv",
        [
            "accuracy",
            "--bench",
            str(bench),
            "--ceilings",
            str(ceilings),
            "--out",
            str(tmp_path / "out"),
            "--var-snap",
            str(tmp_path / "var"),
        ],
    )

    assert accuracy.main() == 1

    out = capsys.readouterr().out
    assert "myna-absent: not installed or not serving, skipped" in out
    assert "myna-other: serves tiny, which has no baseline" in out
    assert "worst clips of myna-fake/cpu/tiny/batch en:" in out
    assert "bad-clip  WER 40%" in out


def test_with_no_backend_to_score_it_fails_rather_than_pass(tmp_path, monkeypatch):
    ceilings = tmp_path / "ceilings.yaml"
    ceilings.write_text("myna-absent: {tiny: {en: 5}}\n")
    monkeypatch.setattr(
        sys,
        "argv",
        ["accuracy", "--ceilings", str(ceilings), "--var-snap", str(tmp_path / "var")],
    )

    assert accuracy.main() == 2
