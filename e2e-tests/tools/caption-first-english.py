#!/usr/bin/python3 -I
"""Read caption-changes.py's JSON and say when English first showed, the
longest the box went without new English, and every notice shown.

Usage: caption-first-english.py CHANGES.json MAX_FIRST_SECONDS MAX_GAP_SECONDS
Exits 1 when English came later than MAX_FIRST_SECONDS, never came, or the
box went without new English for longer than MAX_GAP_SECONDS. Notices are
printed, not judged: a model loading or a one-word draft the speech model
tags as another language shows one for a moment.
"""

import json
import re
import sys

data = json.load(open(sys.argv[1]))
limit = float(sys.argv[2])
max_gap = float(sys.argv[3])
english = [(t, x) for t, x in data["texts"] if re.search(r"[A-Za-z]{3,} [A-Za-z]{2,} [A-Za-z]{2,}", x)]
first = english[0][0] if english else None
stamps = [t for t, _ in english] + [data["seconds"]]
gap = max((b - a for a, b in zip(stamps, stamps[1:])), default=0)
print(f"first English {first} s, longest stretch without a new English draft {gap:.1f} s")
print(f"notices: {data['notices']}")
sys.exit(0 if first is not None and first <= limit and gap <= max_gap else 1)
