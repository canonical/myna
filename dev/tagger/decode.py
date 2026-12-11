"""Applies a tag sequence to whitespace tokens. Shared by training eval,
the eval bridge and (as a spec) the runtime in myna-text.

Tags: 0 KEEP, 1 DELETE, 2 KEEP_STRIP_COMMA, 3 KEEP_CAPITALIZE.
Beyond the tags: a sentence-final mark on a deleted word moves to the last kept
word, and a lowercase word that now opens the text or a sentence (because
words before it were deleted) takes a capital.
"""

KEEP, DELETE, STRIP, CAP = 0, 1, 2, 3
STOPS = ".!?"


def decode(toks: list[str], tags: list[int]) -> str:
    out: list[str] = []
    pending_stop = ""
    opening = True
    deleted_while_opening = False
    for tok, tag in zip(toks, tags, strict=True):
        if tag == DELETE:
            tail = tok.rstrip("\"')")
            if tail and tail[-1] in STOPS:
                pending_stop = tail[-1]
            if opening:
                deleted_while_opening = True
            continue
        if tag == STRIP and tok.endswith(","):
            tok = tok[:-1]
        elif tag == CAP and tok:
            tok = tok[0].upper() + tok[1:]
        if (
            opening
            and deleted_while_opening
            and tok
            and tok[0].islower()
            and not any(c.isupper() for c in tok[1:])
        ):
            tok = tok[0].upper() + tok[1:]
        out.append(tok)
        end = tok.rstrip("\"')")
        opening = bool(end) and end[-1] in STOPS
        deleted_while_opening = False
    if out and pending_stop:
        last = out[-1].rstrip(",;:")
        if not last or last[-1] not in STOPS + "\"')":
            out[-1] = last + pending_stop
    return " ".join(out)
