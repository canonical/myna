"""Folding submissions from many machines into one tracked file.

The whole point of collecting results is comparing machines, so a row's
identity is (machine, label) - not label. Keyed on label alone, merging two
submissions kept one and dropped the other with no warning, which is the
failure these tests exist to prevent.

`merge` is deliberately boring: replace each submitting machine's rows, leave
every other machine alone, refuse the two mistakes that are silent otherwise.
"""

from __future__ import annotations

import json

import pytest
from _records import record

from myna.benchmarker._summarize import (
    _load_latest,
    cmd_merge,
    machine_of,
)


def write_jsonl(path, records) -> None:
    path.write_text("".join(json.dumps(r) + "\n" for r in records), encoding="utf-8")


def read_jsonl(path) -> list[dict]:
    return [json.loads(ln) for ln in path.read_text(encoding="utf-8").splitlines() if ln.strip()]


def submission(machine, *, label="myna-whisper/cpu/tiny/batch", clips=("c1",), **kw):
    cpu = kw.pop("cpu", f"{machine}-cpu")
    return [
        record(label=label, clip=clip, provenance={"machine": machine, "cpu": cpu}, **kw)
        for clip in clips
    ]


class MergeArgs:
    def __init__(self, leaderboard, *results, allow_mixed_corpora=False):
        self.leaderboard = str(leaderboard)
        self.results = [str(r) for r in results]
        self.allow_mixed_corpora = allow_mixed_corpora


# ─── row identity ────────────────────────────────────────────────────────────


def test_a_status_record_binds_to_its_own_machine(tmp_path):
    """Keyed on the label alone, one host's failure would flag every host."""
    path = tmp_path / "leaderboard.jsonl"
    write_jsonl(
        path,
        submission("framework")
        + submission("thinkpad")
        + [
            {
                "machine": "thinkpad",
                "label": "myna-whisper/cpu/tiny/batch",
                "status": "usability_fail",
                "reason": "slow",
            }
        ],
    )
    _, statuses = _load_latest(path)
    assert statuses == {("thinkpad", "myna-whisper/cpu/tiny/batch"): ("usability_fail", "slow")}


# ─── merge ───────────────────────────────────────────────────────────────────


def test_merging_into_an_empty_leaderboard_creates_it(tmp_path, capsys):
    board = tmp_path / "leaderboard.jsonl"
    incoming = tmp_path / "results.jsonl"
    write_jsonl(incoming, submission("framework"))

    cmd_merge(MergeArgs(board, incoming))

    assert len(read_jsonl(board)) == 1
    assert "merged 1 record(s) from framework" in capsys.readouterr().out


def test_resubmitting_replaces_that_machines_rows_only(tmp_path, capsys):
    board = tmp_path / "leaderboard.jsonl"
    write_jsonl(
        board, submission("framework", clips=("c1", "c2"), wer_edits=9) + submission("thinkpad")
    )
    incoming = tmp_path / "results.jsonl"
    write_jsonl(incoming, submission("framework", wer_edits=1))

    cmd_merge(MergeArgs(board, incoming))

    rows = read_jsonl(board)
    framework = [r for r in rows if machine_of(r) == "framework"]
    assert len(framework) == 1
    assert framework[0]["wer_edits"] == 1
    assert len([r for r in rows if machine_of(r) == "thinkpad"]) == 1
    assert "replaced 2 earlier record(s)" in capsys.readouterr().out


def test_a_submission_against_another_corpus_is_refused(tmp_path):
    """Ranking across two corpora ranks nothing: different audio, different
    reference text."""
    board = tmp_path / "leaderboard.jsonl"
    write_jsonl(board, submission("framework"))
    incoming = tmp_path / "results.jsonl"
    write_jsonl(incoming, submission("thinkpad", corpus_id="v1:other"))

    with pytest.raises(SystemExit, match="more than one corpus"):
        cmd_merge(MergeArgs(board, incoming))

    assert len(read_jsonl(board)) == 1  # left untouched


def test_a_submission_scored_under_another_normalizer_is_refused(tmp_path):
    """A WER blended across normalizer versions describes neither scoring
    rule; refuse rather than write a leaderboard that mixes them."""
    board = tmp_path / "leaderboard.jsonl"
    write_jsonl(board, submission("framework"))
    incoming = tmp_path / "results.jsonl"
    write_jsonl(incoming, submission("thinkpad", normalizer_version=2))

    with pytest.raises(SystemExit, match="normalizer versions"):
        cmd_merge(MergeArgs(board, incoming))

    assert len(read_jsonl(board)) == 1  # left untouched


def test_a_hostname_clash_is_refused_before_the_board_is_written(tmp_path):
    board = tmp_path / "leaderboard.jsonl"
    write_jsonl(board, submission("framework", cpu="Ryzen AI 7 350"))
    incoming = tmp_path / "results.jsonl"
    write_jsonl(incoming, submission("framework", cpu="i7-1185G7", clips=("c2",)))

    with pytest.raises(SystemExit, match="more than one CPU"):
        cmd_merge(MergeArgs(board, incoming))


def test_a_pre_manifest_submission_merges_and_summarizes_beside_a_current_one(tmp_path, capsys):
    """Schema 1 rows carry no schema_version, served_runtime or environment
    manifest. Missing is unknown, never an error: old results stay usable."""
    from myna.benchmarker._summarize import SCHEMA_VERSION, cmd_summarize

    old = tmp_path / "old.jsonl"
    new = tmp_path / "new.jsonl"
    write_jsonl(old, [{"type": "machine", "hostname": "framework"}, *submission("framework")])
    write_jsonl(
        new,
        [
            {"type": "machine", "schema_version": SCHEMA_VERSION, "hostname": "zephyrus"},
            *submission(
                "zephyrus",
                schema_version=SCHEMA_VERSION,
                served_runtime={"onnxruntime": "1.23.0"},
            ),
        ],
    )
    board = tmp_path / "leaderboard.jsonl"

    cmd_merge(MergeArgs(board, old, new))
    cmd_summarize(
        type(
            "A",
            (),
            {"infile": str(board), "by_category": True, "sort": "wer", "ci": True, "corpus": None},
        )()
    )

    assert {machine_of(r) for r in read_jsonl(board)} == {"framework", "zephyrus"}
    assert "2 row(s) on 2 machine(s)" in capsys.readouterr().out


def test_merging_nothing_is_an_error(tmp_path):
    board = tmp_path / "leaderboard.jsonl"
    empty = tmp_path / "empty.jsonl"
    empty.write_text("", encoding="utf-8")
    with pytest.raises(SystemExit, match="nothing to merge"):
        cmd_merge(MergeArgs(board, empty))


def test_a_missing_submission_names_the_path(tmp_path):
    with pytest.raises(SystemExit, match="no results at"):
        cmd_merge(MergeArgs(tmp_path / "leaderboard.jsonl", tmp_path / "absent.jsonl"))
