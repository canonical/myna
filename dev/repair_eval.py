#!/usr/bin/env python3
"""Score what takes a speaker's self-repairs out of the text, and what else.

    PYTHONPATH=server/src python3 dev/repair_eval.py \\
        text-snap/evals/self-repair/self-repair-en.md \\
        --text-socket /tmp/text.sock --retraction target/release/examples/retract -v

Systems: `x-no-y` and `anchored` are rules on the cue words (below),
`retraction` is "scratch that" (`cargo build -p myna-core --example
retract`), `step` is the cleanup step as shipped, asked over the provider's
socket. Deleted words are scored, precision first: a word wrongly deleted
is lost, a repair missed only stays.
"""

from __future__ import annotations

import argparse
import re
import subprocess
import sys
from collections.abc import Callable
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parent))

from plugin_eval import Case, Provider, parse

CUE = re.compile(
    r"(?<=[,.?!])\s+(?:(?:oh|uh|er|no|sorry|wait|actually|correction|i mean|or rather"
    r"|or actually|make that)\b,?\s*)+",
    re.I,
)
REACH = 6  # how far back a repair looks for the word it starts again from


def words(text: str) -> list[str]:
    return re.findall(r"[^\W_]+(?:'[^\W_]+)*", text.lower().replace("\u2019", "'"))


def common(a: list[str], b: list[str]) -> int:
    """The longest common subsequence's length."""
    row = [0] * (len(b) + 1)
    for x in a:
        diagonal = 0
        for j, y in enumerate(b, 1):
            diagonal, row[j] = row[j], diagonal + 1 if x == y else max(row[j], row[j - 1])
    return row[-1]


def deletions(prompt: str, golden: str, got: str) -> tuple[int, int, int]:
    """Words deleted rightly, deleted wrongly, and left that should have gone."""
    said, kept, out = words(prompt), words(golden), words(got)
    shared = common(kept, out)
    left = len(out) - shared
    return len(said) - len(kept) - left, len(kept) - shared, left


def total(scores: list[tuple[int, int, int]]) -> dict:
    right, wrong, missed = (sum(s[i] for s in scores) for i in range(3))
    return {
        "precision": right / (right + wrong) if right + wrong else 1.0,
        "recall": right / (right + missed) if right + missed else 1.0,
        "right": right,
        "wrong": wrong,
        "missed": missed,
    }


def cue_rule(text: str, anchored: bool = False) -> str:
    """ "X, no, Y": drop the cue and the end of X that Y says again, from the
    word Y starts with when X has it near its end, else as many words as Y
    has (up to three) unless `anchored`."""
    while match := CUE.search(text):
        before, after = text[: match.start()], text[match.end() :]
        tail = re.split(r"(?<=[,.?!])\s", after, maxsplit=1)[0].split()
        head = before.rstrip(",.?!").split()
        near = [words(w) for w in head[-REACH:]]
        first = words(tail[0]) if tail else []
        found = [i for i, w in enumerate(near) if w == first]
        if found:
            drop = len(near) - found[-1]
        elif anchored or not tail:
            return text
        else:
            drop = min(len(tail), 3)
        text = " ".join([*head[:-drop], after] if drop < len(head) else [after])
    return text


def retraction(binary: str) -> Callable[[str], str]:
    def run(text: str) -> str:
        done = subprocess.run(  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
            [binary], input=text + "\n", capture_output=True, text=True, check=True
        )
        return done.stdout.rstrip("\n")

    return run


def report(name: str, cases: list[Case], run: Callable[[str], str], verbose: bool) -> str:
    scores, exact, damaged, repaired = [], 0, 0, 0
    for case in cases:
        got = run(case.prompt)
        score = deletions(case.prompt, case.golden, got)
        scores.append(score)
        right = words(got) == words(case.golden)
        exact += right
        damaged += "literal" in case.tags and not right
        repaired += "repair" in case.tags and right
        if verbose and (score[1] or (score[2] and name == "step")):
            print(f"  {name} {case.id}: {case.prompt!r} -> {got!r}")
    t = total(scores)
    return (
        f"{name:12} precision {t['precision']:.2f} recall {t['recall']:.2f} "
        f"(words: {t['right']} right, {t['wrong']} wrong, {t['missed']} missed); "
        f"repairs exact {repaired}/{sum('repair' in c.tags for c in cases)}, "
        f"literal damaged {damaged}/{sum('literal' in c.tags for c in cases)}"
    )


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("eval_file", type=Path)
    ap.add_argument("--text-socket", help="a running myna-text provider")
    ap.add_argument("--retraction", help="the built `retract` example of myna-core")
    ap.add_argument("-v", "--verbose", action="store_true")
    args = ap.parse_args()
    setup, cases = parse(args.eval_file.read_text())
    systems: dict[str, Callable[[str], str]] = {
        "x-no-y": cue_rule,
        "anchored": lambda text: cue_rule(text, anchored=True),
    }
    if args.retraction:
        systems["retraction"] = retraction(args.retraction)
    if args.text_socket:
        provider = Provider(args.text_socket, setup)
        systems["step"] = lambda text: provider.run(text, {})
    for name, run in systems.items():
        print(report(name, cases, run, args.verbose))


if __name__ == "__main__":
    main()
