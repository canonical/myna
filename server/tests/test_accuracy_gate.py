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

import accuracy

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
    assert "heard 'heard b'" in worst[0]
    assert "expected 'said b'" in worst[0]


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


def _bench(tmp_path: Path, *, fail_on: str = "", breach: str = "") -> Path:
    """A myna-bench that logs each call's arguments and writes one scored clip
    per `bench` call; `summarize` prints `breach` and fails when there is one."""
    calls = tmp_path / "calls.log"
    row = json.dumps({**_clip("en", "c1", 0.1), "label": "x"})
    summarize = f'echo "{breach}"; echo warned >&2; exit 1' if breach else "exit 0"
    return _script(
        tmp_path / "bench",
        f'echo "$@" >> {calls}\n'
        f'case "$1" in\n'
        f"  summarize) {summarize};;\n"
        f'  bench) [ -z "{fail_on}" ] || case "$*" in *"{fail_on}"*) echo boom >&2; exit 3;; esac\n'
        f"    echo '{row}' >> \"$(echo \"$@\" | sed 's/.*--out //;s/ .*//')\";;\n"
        f"esac\n",
    )


def _run(tmp_path, monkeypatch, ceilings: str, *extra: str, bench: Path | None = None) -> int:
    (tmp_path / "ceilings.yaml").write_text(ceilings)
    monkeypatch.setenv("PATH", f"{tmp_path}:/usr/bin:/bin")
    monkeypatch.setattr(
        sys,
        "argv",
        [
            "accuracy",
            "--bench",
            str(bench or _bench(tmp_path)),
            "--ceilings",
            str(tmp_path / "ceilings.yaml"),
            "--out",
            str(tmp_path / "out"),
            "--var-snap",
            str(tmp_path / "var"),
            *extra,
        ],
    )
    return accuracy.main()


def _calls(tmp_path: Path) -> list[str]:
    return (tmp_path / "calls.log").read_text().splitlines()


def test_the_bench_is_given_the_corpus_the_sockets_the_locales_and_the_gate(tmp_path, monkeypatch):
    _snap(tmp_path / "var", tmp_path, "myna-fake", streaming="true")

    assert _run(tmp_path, monkeypatch, "myna-fake: {tiny: {zh: 12, en: 5}}\n") == 0

    out = tmp_path / "out"
    download, *rest = _calls(tmp_path)
    assert download == (
        f"download-corpus --preset fleurs-smoke:en_us,cmn_hans_cn "
        f"--out {out}/corpus-en_us-cmn_hans_cn"
    )
    socket = tmp_path / "var/myna-fake/common/share/provider/myna.sock"
    label = "myna-fake/cpu/tiny/streaming"

    def bench(category):
        return (
            f"bench --socket {socket} --manifest {out}/corpus-en_us-cmn_hans_cn/manifest.json "
            f"--category {category} --label {label} --out {out}/accuracy.jsonl --streaming"
        )

    assert rest[:2] == [bench("cmn_hans_cn"), bench("en_us")], "in the ceilings' order"
    assert (
        rest[2]
        == f"summarize --in {out}/accuracy.jsonl --no-ci --by-category --gate {out}/ceilings.yaml"
    )
    assert (out / "ceilings.yaml").read_text() == "myna-fake:\n  en: 5\n  zh: 12\n"


def test_a_batch_backend_is_benched_without_the_streaming_flag(tmp_path, monkeypatch):
    _snap(tmp_path / "var", tmp_path, "myna-fake")

    _run(tmp_path, monkeypatch, "myna-fake: {tiny: {en: 5}}\n")

    bench = [c for c in _calls(tmp_path) if c.startswith("bench ")]
    assert len(bench) == 1
    assert "--streaming" not in bench[0]
    assert "--label myna-fake/cpu/tiny/batch" in bench[0]


def test_the_languages_are_downloaded_in_a_fixed_order(tmp_path, monkeypatch):
    _snap(tmp_path / "var", tmp_path, "myna-fake")

    _run(tmp_path, monkeypatch, "myna-fake: {tiny: {zh: 1, ko: 1, de: 1, en: 1}}\n")

    assert "--preset fleurs-smoke:de_de,en_us,ko_kr,cmn_hans_cn " in _calls(tmp_path)[0]


def test_the_ceilings_given_to_the_gate_are_the_scored_backends_only(tmp_path, monkeypatch):
    _snap(tmp_path / "var", tmp_path, "myna-fake")
    _snap(tmp_path / "var", tmp_path, "myna-other")

    _run(tmp_path, monkeypatch, "myna-fake: {tiny: {en: 5}}\nmyna-other: {tiny: {de: 9}}\n")

    gate = (tmp_path / "out/ceilings.yaml").read_text()
    assert "myna-fake:\n  en: 5\n" in gate
    assert "myna-other:\n  de: 9\n" in gate


def test_only_scores_the_snaps_asked_for(tmp_path, monkeypatch, capsys):
    _snap(tmp_path / "var", tmp_path, "myna-fake")
    _snap(tmp_path / "var", tmp_path, "myna-other")

    _run(
        tmp_path,
        monkeypatch,
        "myna-fake: {tiny: {en: 5}}\nmyna-other: {tiny: {de: 9}}\n",
        "--only",
        "myna-other",
    )

    bench = [c for c in _calls(tmp_path) if c.startswith("bench ")]
    assert len(bench) == 1
    assert "--category de_de" in bench[0]
    assert "myna-fake" not in capsys.readouterr().out


def test_a_run_starts_from_no_results_of_an_earlier_one(tmp_path, monkeypatch):
    _snap(tmp_path / "var", tmp_path, "myna-fake")
    out = tmp_path / "out"
    out.mkdir()
    for name in ("accuracy.jsonl", "accuracy.jsonl.1", "accuracy-old.jsonl"):
        (out / name).write_text(json.dumps(_clip("en", "stale", 1.0)) + "\n")
    (out / "keep.txt").write_text("kept")

    _run(tmp_path, monkeypatch, "myna-fake: {tiny: {en: 5}}\n")

    assert "stale" not in (out / "accuracy.jsonl").read_text()
    assert not (out / "accuracy.jsonl.1").exists()
    assert not (out / "accuracy-old.jsonl").exists()
    assert (out / "keep.txt").read_text() == "kept"


def test_a_language_the_bench_could_not_run_is_said_and_the_rest_go_on(
    tmp_path, monkeypatch, capsys
):
    _snap(tmp_path / "var", tmp_path, "myna-fake")

    _run(
        tmp_path,
        monkeypatch,
        "myna-fake: {tiny: {en: 5, de: 5}}\n",
        bench=_bench(tmp_path, fail_on="--category en_us"),
    )

    assert "  en: boom" in capsys.readouterr().err
    assert sum(c.startswith("bench ") for c in _calls(tmp_path)) == 2


def test_a_corpus_that_cannot_be_fetched_stops_the_run(tmp_path, monkeypatch):
    _snap(tmp_path / "var", tmp_path, "myna-fake")
    bench = _script(tmp_path / "bench", 'case "$1" in download-corpus) exit 4;; esac\n')

    with pytest.raises(accuracy.subprocess.CalledProcessError):
        _run(tmp_path, monkeypatch, "myna-fake: {tiny: {en: 5}}\n", bench=bench)


def test_what_the_summary_says_on_stderr_is_passed_on(tmp_path, monkeypatch, capsys):
    _snap(tmp_path / "var", tmp_path, "myna-fake")
    bench = _bench(tmp_path, breach="  myna-fake/cpu/tiny/batch en: WER 40.0% > 5%")

    assert _run(tmp_path, monkeypatch, "myna-fake: {tiny: {en: 5}}\n", bench=bench) == 1

    assert "warned" in capsys.readouterr().err


def test_a_character_error_breach_lists_the_worst_clips_too(tmp_path, monkeypatch, capsys):
    _snap(tmp_path / "var", tmp_path, "myna-fake")
    bench = _bench(tmp_path, breach="  myna-fake/cpu/tiny/batch zh: CER 40.0% > 5%")

    _run(tmp_path, monkeypatch, "myna-fake: {tiny: {zh: 5}}\n", bench=bench)

    assert "worst clips of myna-fake/cpu/tiny/batch zh:" in capsys.readouterr().out


def test_the_summary_without_a_breach_prints_no_worst_clips(tmp_path, monkeypatch, capsys):
    _snap(tmp_path / "var", tmp_path, "myna-fake")
    bench = _bench(tmp_path, breach="all fine")

    _run(tmp_path, monkeypatch, "myna-fake: {tiny: {en: 5}}\n", bench=bench)

    assert "worst clips" not in capsys.readouterr().out


@pytest.mark.parametrize("language", ["zh", "ja", "ko", "yue"])
def test_a_character_language_is_ranked_by_its_character_errors(tmp_path, language):
    results = tmp_path / "r.jsonl"
    rows = [
        {**_clip(language, "a", 0.1), "cer": 0.8},
        {**_clip(language, "b", 0.9), "cer": 0.2},
    ]
    results.write_text("\n".join(json.dumps(r) for r in rows))

    worst = accuracy.worst_clips(results, "myna-fake/cpu/tiny/batch", language)

    assert [line.split()[0] for line in worst] == ["a", "b"]
    assert "CER 80%" in worst[0]


def test_a_word_language_is_ranked_by_its_word_errors(tmp_path):
    results = tmp_path / "r.jsonl"
    rows = [{**_clip("en", "a", 0.1), "cer": 0.8}, {**_clip("en", "b", 0.9), "cer": 0.2}]
    results.write_text("\n".join(json.dumps(r) for r in rows))

    worst = accuracy.worst_clips(results, "myna-fake/cpu/tiny/batch", "en")

    assert [line.split()[0] for line in worst] == ["b", "a"]
    assert "WER 90%" in worst[0]


def test_a_row_without_a_score_or_of_another_label_is_not_a_worst_clip(tmp_path):
    results = tmp_path / "r.jsonl"
    unscored = {k: v for k, v in _clip("en", "unscored", 1.0).items() if k != "wer"}
    other = {**_clip("en", "other", 1.0), "label": "myna-other/cpu/tiny/batch"}
    results.write_text("\n".join(json.dumps(r) for r in [unscored, other, _clip("en", "ok", 0.2)]))

    worst = accuracy.worst_clips(results, "myna-fake/cpu/tiny/batch", "en")

    assert [line.split()[0] for line in worst] == ["ok"]


def test_a_snap_with_a_service_but_no_socket_is_not_serving(tmp_path, monkeypatch):
    _snap(tmp_path / "var", tmp_path, "myna-fake")
    (tmp_path / "var/myna-fake/common/share/provider/myna.sock").unlink()
    monkeypatch.setenv("PATH", f"{tmp_path}:/usr/bin:/bin")

    assert not accuracy.Backend("myna-fake", tmp_path / "var").probe()


@pytest.mark.parametrize("status", ["engine: cpu\n", "model:\n    name: tiny\n", ""])
def test_a_status_that_names_no_engine_or_no_model_is_not_serving(tmp_path, monkeypatch, status):
    _snap(tmp_path / "var", tmp_path, "myna-fake")
    (tmp_path / "myna-fake.status").write_text(status)
    monkeypatch.setenv("PATH", f"{tmp_path}:/usr/bin:/bin")

    assert not accuracy.Backend("myna-fake", tmp_path / "var").probe()


def test_a_command_that_hangs_is_not_serving(tmp_path, monkeypatch):
    _snap(tmp_path / "var", tmp_path, "myna-fake")
    monkeypatch.setenv("PATH", f"{tmp_path}:/usr/bin:/bin")

    def hang(cmd, **kw):
        raise accuracy.subprocess.TimeoutExpired(cmd, 30)

    monkeypatch.setattr(accuracy.subprocess, "run", hang)

    assert not accuracy.Backend("myna-fake", tmp_path / "var").probe()


def test_a_command_that_is_missing_is_not_serving(tmp_path, monkeypatch):
    _snap(tmp_path / "var", tmp_path, "myna-fake")
    monkeypatch.setenv("PATH", "/nonexistent")

    assert not accuracy.Backend("myna-fake", tmp_path / "var").probe()
