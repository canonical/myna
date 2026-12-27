#!/usr/bin/python3 -I
"""Tests for preview-reply.py: python3 -I e2e-tests/tools/test_preview_reply.py"""

import importlib.util
import sys
import unittest
from pathlib import Path

sys.dont_write_bytecode = True
SPEC = importlib.util.spec_from_file_location(
    "preview_reply", Path(__file__).with_name("preview-reply.py")
)
pr = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(pr)

CALL = (
    "method call time=1 sender=:1.50 -> destination=com.canonical.Myna.Dictation "
    "serial={n} path=/com/canonical/Myna/Dictation; "
    'interface=com.canonical.Myna.Dictation; member=PreviewSounds\n   string "{s}"\n'
)
OK = "method return time=2 sender=:1.20 -> destination=:1.50 serial=5 reply_serial={n}\n"
BUSY = (
    "error time=3 sender=:1.20 -> destination=:1.50 "
    "error_name=com.canonical.Myna.Dictation.Error.Busy reply_serial={n}\n"
    '   string "dictation is recording"\n'
)


class PreviewReplyTest(unittest.TestCase):
    def test_a_return_is_ok_and_an_error_is_its_name_in_call_order(self):
        text = CALL.format(n=12, s="marimba") + OK.format(n=12)
        text += CALL.format(n=14, s="marimba") + BUSY.format(n=14)
        self.assertEqual(
            pr.answers(text, "marimba"),
            ["ok", "com.canonical.Myna.Dictation.Error.Busy"],
        )

    def test_another_set_another_sender_and_an_unanswered_call_do_not_count(self):
        text = CALL.format(n=12, s="myna") + OK.format(n=12)
        text += CALL.format(n=15, s="marimba")
        text += "method return time=2 sender=:1.20 -> destination=:1.99 serial=5 reply_serial=15\n"
        self.assertEqual(pr.answers(text, "marimba"), [])

    def test_the_log_line_is_not_what_it_reads(self):
        self.assertEqual(pr.answers("PreviewSounds marimba -> Ok(())\n", "marimba"), [])


if __name__ == "__main__":
    unittest.main()
