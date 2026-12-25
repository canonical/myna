#!/usr/bin/env python3
"""Which store inputs a shard's suites need.

    shard_inputs.py SUITE...

Reads each e2e-tests/suites/SUITE.sh's `# requires:` words and prints the
groups of ci-inputs.sh they name (funasr, nemotron, zh), space separated, in
that order. e2e.yml downloads only those artifacts for the shard.
"""

import re
import sys
from pathlib import Path

SUITES = Path(__file__).resolve().parent.parent / "suites"
GROUPS = (
    ("funasr", re.compile(r"E2E_FUNASR_(SNAP|COMP)$")),
    ("nemotron", re.compile(r"E2E_NEMOTRON_(SNAP|COMP)$")),
    ("zh", re.compile(r"E2E_ZH_DIR$")),
)


def requires(text):
    """The variables a suite's `# requires:` line names, `A|B` split."""
    for line in text.splitlines():
        if line.startswith("# requires:"):
            return [w for word in line.split()[2:] for w in word.split("|")]
    return []


def needed(texts):
    words = {w for text in texts for w in requires(text)}
    return [name for name, pat in GROUPS if any(pat.match(w) for w in words)]


def main(argv):
    texts = [(SUITES / f"{s}.sh").read_text() for s in argv]
    print(" ".join(needed(texts)))


if __name__ == "__main__":
    main(sys.argv[1:])
