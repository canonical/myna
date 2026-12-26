#!/usr/bin/python3 -I
"""Join recorded clips (16 kHz mono S16LE WAVs, tools/voice-*.wav) into one,
silence between them so a speech model cuts at the pauses.

Usage: join-clips.py OUT.wav GAP TAIL CLIP.wav...
  GAP   seconds of silence between the clips
  TAIL  seconds of silence after the last one
Prints the clip's length in seconds, like speech-clip.py.
"""

import sys
import wave


def join(out, gap, tail, clips):
    params, frames = None, []
    for path in clips:
        with wave.open(path) as clip:
            if params is None:
                params = clip.getparams()
            elif clip.getparams()[:3] != params[:3]:
                raise SystemExit(f"{path}: not the format of {clips[0]}")
            if frames:
                frames.append(silence(params, gap))
            frames.append(clip.readframes(clip.getnframes()))
    frames.append(silence(params, tail))
    with wave.open(out, "wb") as clip:
        clip.setparams(params)
        for chunk in frames:
            clip.writeframes(chunk)
    with wave.open(out) as clip:
        return clip.getnframes() / clip.getframerate()


def silence(params, seconds):
    return b"\0" * (int(params.framerate * seconds) * params.sampwidth * params.nchannels)


def main(argv):
    out, gap, tail, clips = argv[1], float(argv[2]), float(argv[3]), argv[4:]
    if not clips:
        raise SystemExit(__doc__)
    print(f"{join(out, gap, tail, clips):.1f}")


if __name__ == "__main__":
    main(sys.argv)
