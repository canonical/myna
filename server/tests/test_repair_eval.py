"""The self-repair eval's own scoring and its rule baseline."""

from __future__ import annotations

import sys
from itertools import pairwise
from pathlib import Path

import pytest

pytestmark = pytest.mark.repo_tree

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "dev"))

import repair_eval  # noqa: E402
from plugin_eval import parse  # noqa: E402

SET = ROOT / "text-snap/evals/self-repair/self-repair-en.md"


def test_the_set_has_as_many_literal_cases_as_repairs():
    _, cases = parse(SET.read_text())
    repairs = [c for c in cases if "repair" in c.tags]
    literal = [c for c in cases if "literal" in c.tags]
    assert len(literal) >= len(repairs) >= 50
    assert len(repairs) + len(literal) == len(cases)


@pytest.mark.parametrize("path", sorted(SET.parent.glob("*.md")), ids=lambda p: p.stem)
def test_a_repair_only_takes_words_away_and_a_literal_case_none(path):
    _, cases = parse(path.read_text())
    for case in cases:
        said, kept = repair_eval.words(case.prompt), repair_eval.words(case.golden)
        if "literal" in case.tags:
            assert said == kept, case.id
        else:
            rest = iter(said)
            assert len(kept) < len(said) and all(w in rest for w in kept), case.id


@pytest.mark.parametrize("path", sorted(SET.parent.glob("*.md")), ids=lambda p: p.stem)
def test_a_repair_does_not_leave_a_word_said_once_twice(path):
    _, cases = parse(path.read_text())
    for case in cases:
        said, kept = repair_eval.words(case.prompt), repair_eval.words(case.golden)
        twice = {a for a, b in pairwise(said) if a == b}
        assert not {a for a, b in pairwise(kept) if a == b} - twice, case.id


def test_words_keep_their_accented_letters():
    assert repair_eval.words("Le à Marie, mañana.") == ["le", "à", "marie", "mañana"]


@pytest.mark.parametrize(
    ("got", "right", "wrong", "missed"),
    [
        ("Meet on Wednesday.", 3, 0, 0),
        ("Meet on Tuesday, no, on Wednesday.", 0, 0, 3),
        ("Meet Wednesday.", 3, 1, 0),
        ("Meet on Tuesday, on Wednesday.", 1, 0, 2),
    ],
)
def test_deleted_words_are_right_wrong_or_missed(got, right, wrong, missed):
    scored = repair_eval.deletions("Meet on Tuesday, no, on Wednesday.", "Meet on Wednesday.", got)
    assert scored == (right, wrong, missed)


def test_precision_counts_the_words_lost_against_it():
    total = repair_eval.total([(3, 1, 0), (0, 0, 3)])
    assert total == {"precision": 0.75, "recall": 0.5, "right": 3, "wrong": 1, "missed": 3}


@pytest.mark.parametrize(
    ("heard", "kept"),
    [
        ("Meet on Tuesday, no, on Wednesday.", "Meet on Wednesday."),
        ("We leave at eight, sorry, nine.", "We leave at nine."),
        ("No, I don't think so.", "No, I don't think so."),
        ("I mean every word of it.", "I mean every word of it."),
    ],
)
def test_the_cue_rule_takes_back_as_much_as_is_put_in_its_place(heard, kept):
    assert repair_eval.cue_rule(heard) == kept
