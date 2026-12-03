"""The pace axis: which feeds a cell runs at, and whether the feed kept up.

A real-time row's latency is only a user's latency if the client delivered
audio on the capture clock. A harness that fell behind (a GC pause, a blocked
event loop, a saturated box) feeds a burst the backend never sees live, and the
finalize latency it measures belongs to neither pace.
"""

from __future__ import annotations

import pytest

from myna.benchmarker._pace import (
    MAX,
    parse_paces,
    starved,
)
from myna.testbed import FedChunk


def feed(*times, chunk=0.1, start=0.0):
    """Chunk k of ``chunk`` seconds, issued at ``times[k]``."""
    return [FedChunk(t=start + t, audio_end=round((k + 1) * chunk, 6)) for k, t in enumerate(times)]


def test_an_empty_feed_is_not_starved():
    assert not starved([])


@pytest.mark.parametrize(
    ("value", "message"),
    [
        (["max", "fast"], "unknown pace"),
        ([], "at least one"),
        ("realtime", "a list"),
        (["max", "max"], "twice"),
    ],
)
def test_a_bad_pace_list_is_refused(value, message):
    with pytest.raises(SystemExit, match=message):
        parse_paces({"pace": value}, (MAX,), "t")
