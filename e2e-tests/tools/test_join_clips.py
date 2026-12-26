#!/usr/bin/python3 -I
"""Tests for join-clips.py: python3 -I e2e-tests/tools/test_join_clips.py"""

import importlib.util
import tempfile
import unittest
import wave
from pathlib import Path

TOOLS = Path(__file__).parent
spec = importlib.util.spec_from_file_location("join_clips", TOOLS / "join-clips.py")
join_clips = importlib.util.module_from_spec(spec)
spec.loader.exec_module(join_clips)


def seconds(path):
    with wave.open(str(path)) as clip:
        return clip.getnframes() / clip.getframerate()


class JoinClips(unittest.TestCase):
    def test_the_gap_goes_between_clips_and_the_tail_after_the_last(self):
        a, b = TOOLS / "voice-choices-steps-12.wav", TOOLS / "voice-choices-steps-10.wav"
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp) / "out.wav"
            length = join_clips.join(str(out), 1.5, 2.0, [str(a), str(b)])
            self.assertAlmostEqual(length, seconds(a) + seconds(b) + 3.5, places=2)
            self.assertAlmostEqual(seconds(out), length, places=3)

    def test_every_recording_is_16_khz_mono_16_bit(self):
        clips = sorted(TOOLS.glob("voice-*.wav"))
        self.assertEqual(len(clips), 23)
        for path in clips:
            with self.subTest(path.name), wave.open(str(path)) as clip:
                self.assertEqual(clip.getparams()[:3], (1, 2, 16000))


if __name__ == "__main__":
    unittest.main()
