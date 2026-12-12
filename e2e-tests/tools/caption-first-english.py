#!/usr/bin/python3 -I
"""Read caption-changes.py's JSON and say when English first showed after
the first heard (untranslated) draft, the longest the box went without new
English, and every notice shown.

Usage: caption-first-english.py CHANGES.json MAX_FIRST_SECONDS MAX_GAP_SECONDS
Exits 1 when English came more than MAX_FIRST_SECONDS after the first heard
draft, never came, the box went without new English for longer than
MAX_GAP_SECONDS, or any notice was shown: a person watching a video should
never be told a step failed. The bound starts at the first draft because
the speech model's own cold start is not what the steps promise.
"""

import json
import re
import sys

data = json.load(open(sys.argv[1]))
limit = float(sys.argv[2])
max_gap = float(sys.argv[3])
words = re.compile(r"[A-Za-z]{3,} [A-Za-z]{2,} [A-Za-z]{2,}")
heard = next((t for t, x in data["texts"] if x.strip()), None)
english = [(t, x) for t, x in data["texts"] if words.search(x)]
first = round(english[0][0] - heard, 2) if english and heard is not None else None
stamps = [t for t, _ in english] + [data["seconds"]]
gap = max((b - a for a, b in zip(stamps, stamps[1:], strict=False)), default=0)
print(
    f"first English {first} s after the first draft (at {heard} s), "
    f"longest stretch without a new English draft {gap:.1f} s"
)
print(f"notices: {data['notices']}")
ok = first is not None and first <= limit and gap <= max_gap and not data["notices"]
sys.exit(0 if ok else 1)
