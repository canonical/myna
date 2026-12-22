#!/usr/bin/python3 -I
"""Tests for field_has_once in dictation-lib.sh: python3 -I e2e-tests/tools/test_field_has_once.py"""

import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

sys.dont_write_bytecode = True
LIB = Path(__file__).with_name("dictation-lib.sh")


def once(text: str) -> bool:
    with tempfile.TemporaryDirectory() as home:
        out = Path(home) / "myna-shot" / "out"
        out.mkdir(parents=True)
        (out / "field.json").write_text(json.dumps({"plain": text}))
        script = f'. "{LIB}"; field_has_once plain "quick brown fox"'
        run = subprocess.run(
            ["bash", "-c", script], env={"HOME": home, "PATH": "/usr/bin:/bin"}, check=False
        )
        return run.returncode == 0


class FieldHasOnce(unittest.TestCase):
    def test_the_words_typed_once_pass(self):
        self.assertTrue(once("The quick brown fox jumps over"))

    def test_the_words_typed_twice_fail(self):
        self.assertFalse(once("The quick brown fox jumps The quick brown fox jumps over"))

    def test_the_words_missing_fail(self):
        self.assertFalse(once("The lazy dog"))


if __name__ == "__main__":
    unittest.main()
