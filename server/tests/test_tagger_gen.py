"""The tagger recipe's example generator (dev/tagger/gen.py)."""

from __future__ import annotations

import random
import sys
from pathlib import Path

import pytest

pytestmark = pytest.mark.repo_tree

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "dev/tagger"))

import gen
from decode import decode

TURNS = [
    "We should meet on Tuesday at the office. I will bring the report.",
    "Sorry, I can't make it today. My sister is visiting from London.",
    "Can you send the file to John before lunch? Actually, I think he has it.",
    "No, I don't think that's right. We need five chairs, not six.",
    "I'll take the bus to work tomorrow morning. It leaves at eight.",
    "Please wait for me at the station. I want to buy some coffee first.",
] * 20
REPAIRS = ["substitution", "resay", "restart", "false_start", "explicit", "polarity"]
LITERAL = ["clean", "keep_template", "cue_pair", "pair", "reduplication"]


@pytest.fixture
def g() -> gen.Gen:
    pool = gen.Pool()
    pool.add(TURNS)
    return gen.Gen(pool, random.Random(7))  # noqa: S311 - reproducible evaluation randomness, not secrets


def units(g: gen.Gen, name: str) -> list[tuple[list[str], list[int]]]:
    made = [getattr(g, name)() for _ in range(200)]
    return [m for m in made if m]


@pytest.mark.parametrize("name", REPAIRS + LITERAL + ["filler", "double"])
def test_a_unit_has_a_tag_a_word_and_decodes_to_fewer_words(g, name):
    made = units(g, name)
    assert made
    for toks, tags in made:
        assert len(toks) == len(tags)
        assert set(tags) <= {gen.KEEP, gen.DELETE, gen.STRIP, gen.CAP}
        assert len(decode(toks, tags).split()) == len(toks) - tags.count(gen.DELETE)


@pytest.mark.parametrize("name", REPAIRS)
def test_a_repair_deletes_something(g, name):
    assert all(gen.DELETE in tags for _, tags in units(g, name))


@pytest.mark.parametrize("name", LITERAL)
def test_a_literal_unit_keeps_every_word(g, name):
    assert all(set(tags) == {gen.KEEP} for _, tags in units(g, name))


def test_a_resaid_sentence_goes_and_its_second_saying_stays(g):
    for toks, tags in units(g, "resay"):
        out = decode(toks, tags)
        assert gen.words(out) in [
            gen.words(t) for turn in TURNS for t in gen.SENT_SPLIT.split(turn)
        ]


def test_unmarked_text_has_no_marks_and_keeps_i(g):
    toks, tags = g.unmarked(["Sorry,", "I'll", "call", "John.", "No,", "Mary."], [1, 0, 0, 0, 1, 0])
    assert toks == ["sorry", "I'll", "call", "John", "no", "mary"]
    assert tags == [1, 0, 0, 0, 1, 0]


def test_an_example_sharing_a_run_with_the_eval_is_held_out(tmp_path):
    held = tmp_path / "set.md"
    held.write_text(
        "prompt: The train leaves at eight, sorry, nine.\ngolden: The train leaves at nine.\n"
    )
    grams = gen.holdout_grams([str(held)])
    assert gen.held(["Yes,", "the", "train", "leaves", "at", "nine.", "Good."], grams)
    assert not gen.held(["The", "train", "leaves", "at", "ten."], grams)
