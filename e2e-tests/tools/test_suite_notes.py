#!/usr/bin/python3 -I
"""Tests for suite_notes.py: python3 -I e2e-tests/tools/test_suite_notes.py"""

import sys
import unittest
from pathlib import Path

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).parent))
import suite_notes  # noqa: E402

SUITE = r"""#!/usr/bin/env bash
# shard: 1
# What the suite proves,
# in short.
#
#   1. the first thing,
#      at length
#   2-3. the others
set -uo pipefail
CHIP="choose another"
pick() { # snap label
    local snap=$1 label=$2
    shot "click:Model, $CHIP" "popclick:$label@$RADIO" shot:$S/"$snap"-picked.png \
        "gone:$label" shot:$S/"$snap"-gone.png
}

step 1 "the first step"
# Why this one.
shot waitfor:Ready@label "sh:true" shot:$S/01-ready.png
assert_on "it is ready" "true"
step 2 "Whisper"
pick myna-whisper Whisper
for size in 20 26; do
    session_shot "font-${size##* }-1"
done
dict 'CHECKPOINT_SUITE=demo checkpoint 02-typed'
"""


class SuiteNotes(unittest.TestCase):
    def setUp(self):
        self.prose, self.found = suite_notes.notes(SUITE)

    def note(self, shot):
        return suite_notes.explain(self.found, shot)

    def test_the_opening_comment_is_the_suite_s_prose(self):
        self.assertEqual(self.prose, ["What the suite proves, in short."])

    def test_a_shot_has_its_step_actions_and_checks(self):
        note = self.note("01-ready")
        self.assertEqual((note.step, note.detail), ("the first step", "the first thing, at length"))
        self.assertEqual(note.comment, "Why this one.")
        self.assertEqual((note.how, note.checks), (["“Ready” shows"], ["it is ready"]))
        self.assertIn("01-ready.png", SUITE.splitlines()[note.line - 1])

    def test_a_shot_in_a_function_takes_its_caller_s_step_and_arguments(self):
        note = self.note("myna-whisper-picked")
        self.assertEqual((note.step, note.detail), ("Whisper", "the others"))
        self.assertEqual(note.how, ["click “Model, choose another”", "pick “Whisper”"])
        gone = self.note("myna-whisper-gone")
        self.assertEqual(gone.how, ["“Whisper” is gone"])
        self.assertIn("-gone.png", SUITE.splitlines()[gone.line - 1])

    def test_session_photographs_and_checkpoints_count_too(self):
        self.assertEqual(self.note("font-26-1").step, "Whisper")
        self.assertEqual(self.note("02-typed").step, "Whisper")

    def test_an_unknown_name_has_no_note(self):
        self.assertIsNone(self.note("99-other"))

    def test_every_suite_can_be_read(self):
        for path in (Path(__file__).parents[1] / "suites").glob("*.sh"):
            if path.name != "lib.sh":
                with self.subTest(path.name):
                    self.assertTrue(suite_notes.notes(path.read_text())[0])


if __name__ == "__main__":
    unittest.main()
