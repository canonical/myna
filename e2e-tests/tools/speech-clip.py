#!/usr/bin/python3 -I
"""Synthesize a speech clip with espeak-ng: slow, low voice, sentences
separated by silence so a speech model cuts at the pauses.

Usage: [SPEECH_VOICE=es-419+m3] speech-clip.py OUT.wav GAP TAIL TEXT...
  GAP   seconds of silence between the TEXT arguments
  TAIL  seconds of silence after the last one
Prints the clip's length in seconds.
"""

import os
import subprocess
import sys
import tempfile
import wave


def main(argv):
    out, gap, tail, texts = argv[1], float(argv[2]), float(argv[3]), argv[4:]
    frames = []
    params = None
    with tempfile.TemporaryDirectory() as tmp:
        for n, text in enumerate(texts):
            path = f"{tmp}/{n}.wav"
            subprocess.run(
                [
                    "espeak-ng",
                    "-v",
                    os.environ.get("SPEECH_VOICE", "en-us+m3"),
                    "-s",
                    "125",
                    "-p",
                    "25",
                    "-w",
                    path,
                    text,
                ],
                check=True,
            )
            with wave.open(path) as clip:
                params = clip.getparams()
                if frames:
                    frames.append(silence(params, gap))
                frames.append(clip.readframes(clip.getnframes()))
    frames.append(silence(params, tail))
    with wave.open(out, "wb") as clip:
        clip.setparams(params)
        for chunk in frames:
            clip.writeframes(chunk)
    with wave.open(out) as clip:
        print(f"{clip.getnframes() / clip.getframerate():.1f}")


def silence(params, seconds):
    return b"\0" * (int(params.framerate * seconds) * params.sampwidth * params.nchannels)


main(sys.argv)
