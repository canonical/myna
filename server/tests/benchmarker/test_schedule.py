"""Repeats, warmup and clip order: what a cell runs, in which order."""

from __future__ import annotations

import pytest

from myna.benchmarker._schedule import (
    Schedule,
    parse_schedule,
    plan_clips,
)

CLIPS = [f"clip-{i}" for i in range(8)]


def order(schedule, clips=CLIPS):
    return [(item.clip, item.repeat, item.phase) for item in plan_clips(clips, schedule)]


def test_the_order_is_pinned_across_interpreters():
    """String seeding hashes with SHA-512, not hash(), so PYTHONHASHSEED and a
    new Python cannot reshuffle a recorded run."""
    first = [i.clip for i in plan_clips(CLIPS, Schedule(repeats=2, seed=0)) if i.repeat == 0]
    assert first == [
        "clip-0",
        "clip-2",
        "clip-1",
        "clip-4",
        "clip-6",
        "clip-7",
        "clip-3",
        "clip-5",
    ]


# ─── config ──────────────────────────────────────────────────────────────────


@pytest.mark.parametrize(
    ("spec", "message"),
    [
        ({"repeats": 0}, "repeats"),
        ({"repeats": "3"}, "repeats"),
        ({"repeats": True}, "repeats"),
        ({"warmup_clips": -1}, "warmup_clips"),
        ({"warmup_clips": 1.5}, "warmup_clips"),
        ({"seed": "x"}, "seed"),
    ],
)
def test_a_bad_schedule_value_is_refused_by_name(spec, message):
    with pytest.raises(SystemExit, match=f"myna-whisper: {message}"):
        parse_schedule(spec, Schedule(), "myna-whisper")
