#!/usr/bin/python3
"""Does a captions File output hold the text the daemon published?

captions-vs-file.py FILE < captions.json

stdin is the daemon's `Captions` JSON; its first caption's `text` up to
`stable` (a byte offset) is the committed text, which never changes. The
file must hold exactly those words, whatever line breaks it puts between
them. Exits 0 when equal, 1 with both texts printed when not.
"""

import json
import sys


def words(text):
    return text.split()


caption = json.load(sys.stdin)["captions"][0]
committed = caption["text"].encode()[: caption["stable"]].decode(errors="ignore")
written = open(sys.argv[1], encoding="utf-8").read()
if words(written) == words(committed):
    print(f"same: {len(words(committed))} words")
    sys.exit(0)
print("committed:", " ".join(words(committed)))
print("file:     ", " ".join(words(written)))
sys.exit(1)
