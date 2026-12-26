"""What the drafts of one uncommitted window remember between ticks.

Every draft decodes the window again, and an offline encoder pays for all of
it each time: 94% of a dictation's decode CPU, growing with the window. Yet
the head of what a draft read does not change when more audio arrives. Words
that ended more than ``lag`` seconds before the window's end are frozen, and
the next draft decodes only from ``context`` seconds before the frozen head,
keeping the words that start past it. The context lets the decoder hear what
leads into the first word it keeps, which a decode that starts in mid-sentence
does not (the tail cap stitched heads into nonsense for that reason, see
`loop._chunked_partial`).

Only display text comes from here, and only for an engine whose encoder is the
cost (the CPU one): on the GPU a draft is mostly fixed cost, and a frozen head
lost more in draft accuracy than the shorter decode saved. Committed text is
decoded once per region, whole, and never reads a draft.
"""

from __future__ import annotations

import re

import numpy as np

from .strategies import Word
from .window import RollingWindow, to_samples

DRAFT_LAG_S = 2.0
DRAFT_CONTEXT_S = 2.0
# The decode starts at the quietest 50 ms in this span around the context edge.
QUIET_BEFORE_S = 1.0
QUIET_AFTER_S = 0.5
QUIET_FRAME_S = 0.05
# Every this many drafts decode the whole window again and let it replace the
# head, so a word frozen on a short look is corrected within a couple of seconds.
REFRESH_EVERY = 4
# A frozen word the next decode places again, a frame or two late.
STITCH_SLACK_S = 0.3


def _same(a: str, b: str) -> bool:
    return re.sub(r"\W", "", a).lower() == re.sub(r"\W", "", b).lower()


class Drafts:
    """The words frozen so far in this window, and where the next draft starts."""

    def __init__(self, lag: float = DRAFT_LAG_S, context: float = DRAFT_CONTEXT_S) -> None:
        self.lag = lag
        self.context = context
        self.frozen: list[Word] = []
        self.freeze_at = 0.0
        self.ticks = 0
        self.whole = False

    def reset(self) -> None:
        """The window was cut: nothing frozen belongs to the next one."""
        self.frozen = []
        self.freeze_at = 0.0
        self.ticks = 0
        self.whole = False

    def first_sample(self, window: RollingWindow) -> int | None:
        """Where the next draft decodes from, or ``None`` for the whole window.

        A window that opens in the middle of a word is one the model often
        reads as nothing or as garbage (see the Parakeet window collapse in
        server/.kb/model-evaluation.md), so the start is the quietest 50 ms
        near ``context`` before the frozen head, not the context's exact edge."""
        self.ticks += 1
        self.whole = bool(REFRESH_EVERY) and self.ticks % REFRESH_EVERY == 0
        if not self.frozen or self.whole:
            return None
        aim = self.freeze_at - self.context
        lo = max(window.retained_start, to_samples(aim - QUIET_BEFORE_S))
        hi = max(lo, min(window.received, to_samples(aim + QUIET_AFTER_S)))
        frame = to_samples(QUIET_FRAME_S)
        if QUIET_BEFORE_S <= 0 or hi - lo < 2 * frame:
            return max(window.retained_start, to_samples(aim))
        audio = window.samples(first=lo, end=hi)
        n = len(audio) // frame
        energy = np.square(audio[: n * frame].reshape(n, frame)).mean(axis=1)
        return lo + int(np.argmin(energy)) * frame + frame // 2

    def stitch(self, words: list[Word], end: float) -> list[Word]:
        """The draft's words: the frozen head, then what this decode read past
        it. Words that have settled by ``end`` join the head."""
        tail = words
        if self.whole:
            self.frozen, self.freeze_at = [], 0.0
        if self.frozen:
            tail = [w for w in words if (w.start + w.end) / 2 >= self.freeze_at]
            while (
                tail
                and _same(tail[0].text, self.frozen[-1].text)
                and tail[0].start < self.freeze_at + STITCH_SLACK_S
            ):
                tail = tail[1:]
        settled = 0
        while settled < len(tail) and tail[settled].end <= end - self.lag:
            settled += 1
        if settled:
            self.frozen = self.frozen + tail[:settled]
            self.freeze_at = tail[settled - 1].end
        return self.frozen + tail[settled:]
