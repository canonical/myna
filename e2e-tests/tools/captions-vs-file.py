#!/usr/bin/python3
"""Does a captions File output hold the text the daemon published?

captions-vs-file.py [--part] FILE < captions.json

stdin is the daemon's `Captions` JSON; its first caption's `text` up to
`stable` (a byte offset) is the committed text, which never changes. The
file must hold exactly those words, whatever line breaks it puts between
them. With --part the file may have started after the captions did (it was
granted later): its words must then be one run of the committed text.
Exits 0 when they match, 1 with both texts printed when not.
"""

import json
import sys


def words(text):
    return text.split()


part = sys.argv[1] == "--part"
caption = json.load(sys.stdin)["captions"][0]
committed = caption["text"].encode()[: caption["stable"]].decode(errors="ignore")
written = open(sys.argv[-1], encoding="utf-8").read()
have, said = words(written), words(committed)
if have == said or (
    part and have and any(said[i : i + len(have)] == have for i in range(len(said)))
):
    print(f"same: {len(have)} words")
    sys.exit(0)
print("committed:", " ".join(words(committed)))
print("file:     ", " ".join(words(written)))
sys.exit(1)
