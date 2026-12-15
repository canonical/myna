#!/usr/bin/env python3
"""Synthetic audio for a plugin eval: espeak-ng reads every prompt.

    python3 dev/plugin_eval_synth.py text-snap/evals/punctuation/spoken-punctuation-en-GB.md OUTDIR

One `NN.wav` per case. Each command phrase is spoken as its own utterance
with a pause either side, as a person gives it a beat; cases tagged
`false-friend` or `literal` are read straight through. The voice is a
robot: scores from this audio prove the runner and show a regression
moves the score, they say nothing about a real speaker.
"""

from __future__ import annotations

import argparse
import subprocess
import sys
import tempfile
import wave
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import plugin_eval

PAUSE_S = 0.45
VOICE = "en-gb-x-rp"


def speak(text: str, path: Path) -> None:
    subprocess.run(["espeak-ng", "-v", VOICE, "-s", "150", "-w", str(path), text], check=True)  # noqa: S603, S607 - trusted local argv; approval in lint-suppressions.toml


def synthesize(parts: list[str], out: Path) -> None:
    with tempfile.TemporaryDirectory() as tmp:
        frames, params = [], None
        for i, part in enumerate(parts):
            piece = Path(tmp) / f"{i}.wav"
            speak(part, piece)
            with wave.open(str(piece)) as w:
                params = params or w.getparams()
                frames.append(w.readframes(w.getnframes()))
        gap = b"\0" * (round(params.framerate * PAUSE_S) * params.sampwidth * params.nchannels)
        joined = Path(tmp) / "joined.wav"
        with wave.open(str(joined), "wb") as w:
            w.setparams(params)
            w.writeframes(gap.join(frames))
        # The speech sockets take 16 kHz mono 16-bit only.
        subprocess.run(  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
            [  # noqa: S607 - trusted local argv; approval in lint-suppressions.toml
                "ffmpeg",
                "-v",
                "error",
                "-y",
                "-i",
                str(joined),
                "-ar",
                "16000",
                "-ac",
                "1",
                str(out),
            ],
            check=True,
        )


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("eval_file", type=Path)
    ap.add_argument("outdir", type=Path)
    args = ap.parse_args()
    setup, cases = plugin_eval.parse(args.eval_file.read_text())
    said = plugin_eval.phrases((args.eval_file.parent / setup["commands"]).read_text())
    args.outdir.mkdir(parents=True, exist_ok=True)
    for case in cases:
        beats = [] if set(case.tags) & set(plugin_eval.UNBEATEN) else said
        synthesize(plugin_eval.pieces(case.prompt, beats), args.outdir / f"{case.id}.wav")
    print(f"{len(cases)} clips in {args.outdir}")


if __name__ == "__main__":
    main()
