#!/usr/bin/env python3
"""Judge dev/lab/probes/stop-tail.sh: how far past the stop press capture ran.

    stop-tail-check.py OUT_DIR   (a lab result: ~/.cache/agent-tmp/myna/lab/NAME/DESKTOP/)

The clip steps its tone up 25 Hz every 50 ms from 500 Hz, so the dominant
frequency of the last 40 ms of what the backend was sent is the clip position
where capture ended. That position minus the press, measured from the start
of the clip, is the tail (the clip starts some tens of ms late, so the tail
is read a little short). The tone must be pure through the tail: the stop
cue, played into the same microphone, would break that.

A third run plays the tone over 1.5 s before the press: the input is quiet at
the release, so capture must end at once, as long as the control's (no tail).
"""

import sys
import wave
from pathlib import Path

import numpy as np


def say(line: str) -> None:
    sys.stdout.write(line + "\n")


RATE, SEG, F0, STEP = 16000, 0.05, 500.0, 25.0


def dominant(x):
    spec = np.abs(np.fft.rfft(x * np.hanning(len(x)), n=len(x) * 8))
    freqs = np.fft.rfftfreq(len(x) * 8, 1 / RATE)
    i = int(np.argmax(spec))
    band = (freqs > freqs[i] - 80) & (freqs < freqs[i] + 80)
    return freqs[i], float((spec[band] ** 2).sum() / (spec**2).sum())


def main(out: Path) -> int:
    failed = False
    result, purity, cue, after_on = {}, {}, {}, {}
    for line in (out / "times.txt").read_text().splitlines():
        name, tail_ms, t_play, t_press, t_rec, t_on = line.split()
        pcm = np.frombuffer((out / f"pcm-{name}" / "1.pcm").read_bytes(), "<i2").astype(float)
        # How long capture ran past the press, but for a constant start-up
        # lag the runs share: the length less the time from the toggle on.
        after_on[name] = len(pcm) / RATE - (float(t_press) - float(t_on))
        if name == "quiet":
            continue
        end_f, _ = dominant(pcm[-int(0.04 * RATE) :])
        clip_end = (end_f - F0) / STEP * SEG + SEG
        tail = clip_end - (float(t_press) - float(t_play))
        # Purity of every 50 ms window in the last 400 ms.
        pure = min(
            dominant(pcm[-int(w * SEG * RATE) - int(0.05 * RATE) : len(pcm) - int(w * SEG * RATE)])[
                1
            ]
            for w in range(8)
        )
        result[name], purity[name] = tail, pure
        with wave.open(str(out / f"mic-{name}.wav")) as w:
            mic = np.frombuffer(w.readframes(w.getnframes()), "<i2").astype(float)
        # The microphone itself, after the tail: the cue has played, so the
        # tone is no longer alone.
        a = int((float(t_press) - float(t_rec) + 0.40) * RATE)
        after = [dominant(mic[i : i + 800])[1] for i in range(a, a + int(0.6 * RATE), 800)]
        cue[name] = min(after)
        say(f"{'':8s} microphone 0.4 to 1.0 s after the press: lowest purity {cue[name]:.2f}")
        say(
            f"{name:8s} tail asked {tail_ms:>4s} ms: capture ran {tail * 1000:4.0f} ms"
            f" past the press; tone purity in the last 400 ms {pure:.2f}"
        )
    if not (0.15 <= result["tail"] <= 0.45):
        say("FAIL: the tail is not about 250 ms")
        failed = True
    quiet = after_on["quiet"] - after_on["control"]
    say(
        "quiet    the tone ended 1.5 s before the press: capture ran"
        f" {quiet * 1000:4.0f} ms past the control"
    )
    if quiet > 0.10:
        say("FAIL: the input was quiet at the press and the tail was kept")
        failed = True
    if result["control"] > 0.10:
        say("FAIL: the control (no tail) ran on past the press")
        failed = True
    if purity["tail"] < 0.9:
        say("FAIL: something other than the clip's tone is in the tail")
        failed = True
    if cue["tail"] > 0.8:
        say("FAIL: no stop cue reached the microphone, so its absence from the tail proves nothing")
        failed = True
    say("FAIL" if failed else "PASS")
    return int(failed)


if __name__ == "__main__":
    sys.exit(main(Path(sys.argv[1])))
