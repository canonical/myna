#!/usr/bin/python3 -I
"""Tests for paste_chord in dictation-lib.sh (python3 -I this file)."""

import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

sys.dont_write_bytecode = True
LIB = Path(__file__).with_name("dictation-lib.sh")


def paste(first_press: str) -> tuple[str, int, str]:
    """The field after paste_chord, the chords pressed, and the retry log.

    The first ctrl+v leaves `first_press` in the field, the second pastes.
    """
    with tempfile.TemporaryDirectory() as home:
        out = Path(home) / "myna-shot" / "out"
        out.mkdir(parents=True)
        field = out / "field.json"
        field.write_text(json.dumps({"plain": ""}))
        presses = Path(home) / "presses"
        script = f"""
        . "{LIB}"
        key() {{
            echo "$1" >> "{presses}"
            if [ "$(wc -l < "{presses}")" = 1 ]; then text='{first_press}'; else text=pasted; fi
            printf '{{"plain": "%s"}}' "$text" > "{field}"
        }}
        field_clear() {{ printf '{{"plain": ""}}' > "{field}"; }}
        field_focus() {{ :; }}
        wait_until() {{ shift; "$@"; }}
        paste_chord
        """
        subprocess.run(
            ["bash", "-c", script], env={"HOME": home, "PATH": "/usr/bin:/bin"}, check=True
        )
        log = out / "press-retries.log"
        return (
            json.loads(field.read_text())["plain"],
            len(presses.read_text().split()),
            log.read_text() if log.exists() else "",
        )


class PasteChord(unittest.TestCase):
    def test_a_paste_that_took_is_pressed_once(self):
        self.assertEqual(paste("pasted"), ("pasted", 1, ""))

    def test_a_chord_that_lost_its_modifier_is_pressed_again(self):
        text, presses, log = paste("v")
        self.assertEqual((text, presses), ("pasted", 2))
        self.assertIn("bare v", log)


if __name__ == "__main__":
    unittest.main()
