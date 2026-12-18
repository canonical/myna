#!/usr/bin/python3 -I
"""Tests for CLIP_WORDS: python3 -I e2e-tests/tools/test_clip_words.py"""

import re
import unittest
from pathlib import Path

LIB = Path(__file__).parents[1] / "suites" / "lib.sh"
SENTENCES = [
    "He could arrange that satisfactorily, for Carey would be glad to wait, if necessary.",
    "He would see how things turned out tomorrow, and then he would talk to her.",
    "They were going to meet as usual.",
    "She had not been able to get away this morning.",
    "He went in and examined his letters, but there was nothing from Kerry.",
    "His first impulse was to write but four words in reply.",
    "Go to the devil.",
    "Many little wrinkles gathered between his eyes as he contemplated this,",
    "and his brow moistened.",
]


class ClipWords(unittest.TestCase):
    def setUp(self):
        (self.words,) = re.findall(r"^CLIP_WORDS='(.+)'$", LIB.read_text(), re.M)

    def test_every_sentence_of_the_clip_is_recognised(self):
        for sentence in SENTENCES:
            with self.subTest(sentence):
                self.assertRegex(sentence.lower(), self.words)

    def test_what_models_make_of_silence_is_not(self):
        for text in ("", "Yeah.", "Thank you.", "The purple elephant ordered seventeen umbrellas."):
            with self.subTest(text):
                self.assertNotRegex(text.lower(), self.words)


if __name__ == "__main__":
    unittest.main()
