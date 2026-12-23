#!/usr/bin/python3 -I
"""Checks on the text a dictation typed, against the pieces the daemon
logged as committed (its debug tier prints `committed N chars: "..."`).

  typed-check.py pieces            journal on stdin -> JSON list of pieces
  typed-check.py joined PIECES TEXT  the pieces, joined, are the text typed
  typed-check.py seams TEXT        no seam of a pause cut shows in the text
  typed-check.py history FILE      Past Dictations facts of the last entry:
                                   prints "unchanged=N heard_is_typed=0|1"
"""

import json
import re
import sys

PIECE = re.compile(r'committed \d+ chars: "(.*)"$')
ESCAPES = {"n": "\n", "t": "\t", "r": "\r", '"': '"', "'": "'", "\\": "\\"}


def unescape(text):
    def one(m):
        if m.group(1).startswith("u{"):
            return chr(int(m.group(1)[2:-1], 16))
        return ESCAPES[m.group(1)]

    return re.sub(r"\\(u\{[0-9a-f]+\}|.)", one, text)


def pieces(journal):
    return [unescape(m.group(1)) for line in journal.splitlines() if (m := PIECE.search(line))]


# What a join of pause-cut regions gets wrong, in a text that has no proper
# noun, abbreviation or number in it.
SEAMS = [
    (r"\s[.,;:!?]", "a space before a closing mark"),
    (r"[a-z]{2,}[.?!] [a-z]", "a sentence end followed by a lowercase word"),
    (r"[a-z,] [A-HJ-Z][a-z]+", "a capitalised word in mid-sentence"),
    (r"  +", "two spaces"),
]


def seams(text):
    bad = [f"{why}: {m.group(0)!r}" for pattern, why in SEAMS for m in re.finditer(pattern, text)]
    if not re.search(r"[.?!]$", text.strip()):
        bad.append(f"no sentence end: {text.strip()[-20:]!r}")
    return bad


def main(argv):
    cmd = argv[1]
    if cmd == "pieces":
        print(json.dumps(pieces(sys.stdin.read())))
    elif cmd == "joined":
        joined = "".join(json.loads(open(argv[2], encoding="utf-8").read()))
        text = open(argv[3], encoding="utf-8").read()
        if joined.strip() != text.strip():
            sys.exit(f"pieces joined: {joined!r}\ntyped:         {text!r}")
    elif cmd == "seams":
        bad = seams(open(argv[2], encoding="utf-8").read())
        if bad:
            sys.exit("\n".join(bad))
    elif cmd == "history":
        last = [json.loads(line) for line in open(argv[2], encoding="utf-8") if line.strip()][-1]
        used = [s for s in last["steps"] if s["skipped"] is None or s.get("used", 0) > 0]
        same = sum(1 for s in used if s["input"] == s["output"])
        print(f"unchanged={same} heard_is_typed={int(last['heard'] == last['typed'])}")
    elif cmd == "unrun":
        # unrun HISTORY TASK: the last dictation's step TASK did not run, and
        # what was typed is what was heard, apart from case and punctuation.
        last = [json.loads(line) for line in open(argv[2], encoding="utf-8") if line.strip()][-1]
        ran = [
            s
            for s in last["steps"]
            if s["task"] == argv[3] and (s["skipped"] is None or s.get("used", 0) > 0)
        ]
        if ran:
            sys.exit(f"{argv[3]} ran: {ran}")

        def words(t):
            return re.sub(r"\W+", " ", t).lower().split()

        if words(last["heard"]) != words(last["typed"]):
            sys.exit(f"heard {last['heard']!r}, typed {last['typed']!r}")
    else:
        sys.exit(f"unknown command {cmd}")


main(sys.argv)
