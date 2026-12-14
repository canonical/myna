#!/usr/bin/python3 -I
"""Tests for typed-score.py: python3 -I e2e-tests/tools/test_typed_score.py

The lines are what each backend typed for the synthesized clip on the CI
guests of main's E2E runs of 2026-12-13/14 (starved xubuntu noble 2 ones
included); the near-misses are real, the rest is what must still fail.
"""

import importlib.util
import sys
import unittest
from pathlib import Path

sys.dont_write_bytecode = True
SPEC = importlib.util.spec_from_file_location(
    "typed_score", Path(__file__).with_name("typed-score.py")
)
ts = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(ts)

EN = "the quick brown fox jumps over the lazy dog"
ZH = "今天天气很好，我们一起去公园散步。"

NEAR = {
    "myna-parakeet": [
        "The quick brown fox jumps over the lazy dog.",
        "A quick brown fox jumps over the lazy dog.",
        "The quick brown fox jumps over a lazy dog.",
        "The quick rowpox jumps over the lazy dog.",
        "The quick brown fox jumps over the lazy dog. Thank you.",
    ],
    "myna-nemotron": [
        "The quick brown fox jump over the lazy dog",
        "The quick brown fox jumps over the laz y dog",
        "The quick brown fox jum ps over the lazy dog",
        "The quick brown fox jump sover the lazy dog",
        "The quick round fox jumps over the laz y dog",
        "The quick brown fox j umps over the lazy dog",
    ],
    "myna-whisper": [
        "The quick brown fox dumps over the lazy dog.",
        "The quick round fox dumps over the lazy dog.",
        "A quick brown fox jump over the lazy dog",
    ],
}
FUNASR_EN = [
    "A quick round a stumble over the rainy no.",
    "A quickick round f jumped over thelay dog.",
    "A quick round f st over melanly nog.",
    "A weak round ox jumped over a rainy no.",
    "A wick brown f stumble over the rainy no.",
    "A quick round a st over thelay no.",
]
FUNASR_ZH = ["今天天气很好，我们一起去公园散步。", "今天天气很好，我们一起去公原散步。"]


class Score(unittest.TestCase):
    def test_near_misses_pass(self):
        for snap, lines in NEAR.items():
            for line in lines:
                with self.subTest(snap=snap, line=line):
                    self.assertEqual(ts.verdict(snap, "en", EN, line), None)

    def test_garbled_funasr_english_passes(self):
        for line in FUNASR_EN:
            with self.subTest(line=line):
                self.assertEqual(ts.verdict("myna-funasr", "en", EN, line), None)

    def test_chinese_passes(self):
        for line in FUNASR_ZH:
            with self.subTest(line=line):
                self.assertEqual(ts.verdict("myna-funasr", "zh", ZH, line), None)

    def test_empty_fails_everywhere(self):
        for snap, lang, ref in [(s, "en", EN) for s in NEAR] + [
            ("myna-funasr", "en", EN),
            ("myna-funasr", "zh", ZH),
        ]:
            for line in ["", "  \n", ".", "..."]:
                with self.subTest(snap=snap, line=line):
                    self.assertIn("nothing", ts.verdict(snap, lang, ref, line))

    def test_garbage_fails(self):
        garbage = [
            "asdf qwer zxcv",
            "Thank you for watching!",
            "You Thank you for watching!",
            "Sous-titrage Societe Radio-Canada",
            "A quick round a silver Malayian dog.",
        ]
        for snap in NEAR:
            for line in garbage:
                with self.subTest(snap=snap, line=line):
                    self.assertIn("error rate", ts.verdict(snap, "en", EN, line))

    def test_wrong_language_fails(self):
        self.assertIn("error rate", ts.verdict("myna-parakeet", "en", EN, ZH))
        self.assertIn("error rate", ts.verdict("myna-funasr", "zh", ZH, "the quick brown fox"))
        self.assertIn("error rate", ts.verdict("myna-funasr", "en", EN, ZH))

    def test_an_unknown_backend_is_an_error(self):
        with self.assertRaises(KeyError):
            ts.verdict("myna-nope", "en", EN, EN)

    def test_cer_ignores_case_marks_and_spaces(self):
        self.assertEqual(ts.cer("The Quick, brown fox.", "the quickbrown fox"), 0.0)
        self.assertAlmostEqual(ts.cer("abcd", "abxd"), 0.25)


if __name__ == "__main__":
    unittest.main()
