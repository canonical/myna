#!/usr/bin/python3 -I
"""Scores what a dictation typed against the sentence the clip says, by
character error rate (case, spaces and marks ignored), with a limit per
backend and language.

  typed-score.py SNAP LANG REFERENCE   typed text on stdin; exit 1 when the
                                       text is empty or too far from REFERENCE

The limits are twice the worst near-miss seen on the CI guests of main's E2E
runs of 2026-12-13/14, starved ones included: a word the guest mangled or
split ("rowpox", "laz y") passes, nothing, a hallucination and the wrong
language fail. FunASR's English is espeak-ng's garble by design (see
backends.sh), so its limit only separates it from nothing and from Chinese.
"""

import re
import sys

LIMITS = {
    ("myna-parakeet", "en"): 0.25,
    ("myna-nemotron", "en"): 0.25,
    ("myna-whisper", "en"): 0.25,
    ("myna-funasr", "en"): 0.8,
    ("myna-funasr", "zh"): 0.3,
}


def squash(text):
    return re.sub(r"[\W_]+", "", text.lower())


def distance(a, b):
    prev = list(range(len(b) + 1))
    for i, x in enumerate(a, 1):
        cur = [i]
        for j, y in enumerate(b, 1):
            cur.append(min(prev[j] + 1, cur[-1] + 1, prev[j - 1] + (x != y)))
        prev = cur
    return prev[-1]


def cer(reference, typed):
    ref = squash(reference)
    return distance(squash(typed), ref) / len(ref)


def verdict(snap, lang, reference, typed):
    """None when the text is close enough, else why not."""
    limit = LIMITS[(snap, lang)]
    if not squash(typed):
        return "nothing was typed"
    rate = cer(reference, typed)
    if rate > limit:
        return f"character error rate {rate:.2f} is over {snap}'s {limit} for {lang}"
    return None


def main(argv):
    snap, lang, reference = argv[1:4]
    typed = sys.stdin.read()
    why = verdict(snap, lang, reference, typed)
    rate = cer(reference, typed) if squash(typed) else 1.0
    print(
        f"typed {typed.strip()!r}, want {reference!r}: "
        f"error rate {rate:.2f}, limit {LIMITS[(snap, lang)]}"
    )
    if why:
        print(why)
    return 1 if why else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
