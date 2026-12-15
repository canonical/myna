"""Uncertainty for `myna-bench summarize` and `compare`.

A point estimate is only publishable with its interval, so the interval
machinery is pinned against known distributions: seeded simulations check that
a 95% interval covers the true value about 95% of the time, and that the paired
test finds a planted difference and does not invent one.
"""

from __future__ import annotations

import math

import numpy as np
import pytest

from myna.benchmarker._bootstrap import Interval, _bounds, cell_intervals, paired
from myna.benchmarker._stats import (
    ClipSample,
    latency_percentile,
    nearest_rank,
    percentile,
    repeat_cv,
)

# Enough resamples for a stable interval, few enough to keep a simulation of
# hundreds of datasets inside a second or two.
QUICK = 400


def clip(**fields) -> ClipSample:
    return ClipSample(**fields)


# ─── point estimates ────────────────────────────────────────────────────────


@pytest.mark.parametrize(
    ("q", "expected"),
    [(0.0, 1.0), (0.5, 3.0), (0.95, 5.0), (1.0, 5.0)],
)
def test_nearest_rank_indexes_the_sorted_values_and_clamps_at_the_top(q, expected):
    assert nearest_rank([5.0, 1.0, 4.0, 2.0, 3.0], q) == expected


def test_nearest_rank_of_nothing_is_none():
    assert nearest_rank([], 0.5) is None


@pytest.mark.parametrize(("q", "n"), [(0.95, 59), (0.99, 299)])
def test_a_tail_percentile_below_its_floor_is_refused(q, n):
    assert percentile([1.0] * n, q) is None


def test_repeat_cv_is_the_median_within_clip_spread():
    # CVs 0 (identical repeats), 0.1 and 0.2 (sample std / mean) -> median 0.1.
    groups = [(2.0, 2.0), (1.8, 2.2, 2.0), (1.6, 2.4, 2.0)]
    assert repeat_cv(groups) == pytest.approx(0.1)


def test_repeat_cv_skips_a_clip_whose_repeats_average_zero():
    assert repeat_cv([(0.0, 0.0), (1.8, 2.2, 2.0)]) == pytest.approx(0.1)


# ─── cell intervals ─────────────────────────────────────────────────────────


def test_a_tail_interval_below_its_floor_is_refused():
    clips = [clip(latencies=(0.1 * i,)) for i in range(59)]
    intervals = cell_intervals(clips, resamples=QUICK, seed=0)
    assert intervals["p95_final"].estimate is None
    assert intervals["p95_final"].low is None
    assert intervals["p50_final"].estimate is not None


def test_no_clips_have_no_intervals():
    intervals = cell_intervals([], resamples=QUICK, seed=0)
    assert set(intervals.values()) == {Interval(None, None, None)}


def test_a_point_no_resample_can_reproduce_keeps_its_estimate_without_bounds():
    """The only timed clip can go undrawn: then no resample has a median."""
    clips = [clip(latencies=(0.1,)), clip()]
    for seed in range(64):
        p50 = cell_intervals(clips, resamples=1, seed=seed)["p50_final"]
        if p50.low is None:
            break
    else:
        pytest.fail("no seed left the latency clip undrawn")
    assert (p50.estimate, p50.high) == (0.1, None)


def test_a_one_word_reference_still_scores():
    assert cell_intervals([clip(wer_edits=1, ref_words=1)], resamples=QUICK)["wer"].estimate == 1.0


def test_a_draw_of_only_empty_references_is_left_out_not_infinite():
    """Insertions against an empty reference have no rate; a resample that
    drew only that clip says nothing about WER, rather than infinitely much."""
    clips = [clip(wer_edits=3, ref_words=0), clip(wer_edits=1, ref_words=10)]
    wer = cell_intervals(clips, resamples=QUICK, seed=0)["wer"]
    assert math.isfinite(wer.high)


def test_the_bounds_are_the_central_95_percent_of_the_replicates():
    assert _bounds(np.arange(1001.0)) == pytest.approx((25.0, 975.0))


def test_a_cell_with_an_unscored_clip_has_no_whisper_interval():
    """As in the table: an interval over the scored subset is not the cell's."""
    clips = [clip(wer_whisper_edits=1, ref_words_whisper=4), clip(whisper_scored=False)]
    intervals = cell_intervals(clips, resamples=QUICK, seed=0)
    assert intervals["wer_whisper"] == Interval(None, None, None)
    assert intervals["cer_whisper"] == Interval(None, None, None)


@pytest.mark.parametrize("n", range(61, 80))
def test_the_resampled_p95_uses_the_tables_rank(n):
    clips = [clip(latencies=(float(i),)) for i in range(n)]
    point = cell_intervals(clips, resamples=QUICK, seed=0)["p95_final"].estimate
    assert point == latency_percentile(clips, 0.95)


def _covered(interval, truth) -> bool:
    return interval.low <= truth <= interval.high


def test_the_median_latency_interval_covers_the_true_median():
    rng = np.random.default_rng(5)
    sims, hits, scale = 300, 0, 0.4
    truth = scale * math.log(2)  # median of an exponential
    for sim in range(sims):
        draws = rng.exponential(scale, size=80)
        clips = [clip(latencies=(float(d),)) for d in draws]
        hits += _covered(cell_intervals(clips, resamples=QUICK, seed=sim)["p50_final"], truth)
    assert 0.90 <= hits / sims <= 0.99


# ─── paired comparison ──────────────────────────────────────────────────────


def _system(rng, words, rate):
    return {
        f"c{i}": clip(
            wer_edits=int(rng.binomial(w, rate)),
            ref_words=int(w),
            latencies=(float(rng.exponential(0.3)),),
        )
        for i, w in enumerate(words)
    }


def test_a_difference_no_resample_undoes_has_the_smallest_p_its_resamples_allow():
    """Every replicate of a pure shift is the shift itself, so none is as
    extreme as zero: p is 1 / (B + 1), whatever B is, chunked or not."""
    a = {f"c{i}": clip(latencies=(0.1 * i,)) for i in range(20)}
    b = {cid: clip(latencies=tuple(v + 1.0 for v in s.latencies)) for cid, s in a.items()}
    assert paired(b, a, resamples=1500, seed=0)["p50_final"].p_value == 1 / 1501


def test_the_paired_test_is_reproducible_under_the_seed():
    rng = np.random.default_rng(4)
    words = rng.integers(5, 40, size=30)
    a, b = _system(rng, words, 0.1), _system(rng, words, 0.12)
    assert paired(a, b, resamples=QUICK, seed=3) == paired(a, b, resamples=QUICK, seed=3)


def test_identical_systems_have_no_difference_at_all():
    rng = np.random.default_rng(1)
    a = _system(rng, rng.integers(5, 40, size=30), 0.1)
    wer = paired(a, a, resamples=QUICK, seed=0)["wer"]
    assert (wer.estimate, wer.low, wer.high, wer.p_value) == (0.0, 0.0, 0.0, 1.0)


def test_the_paired_test_refuses_disjoint_clips():
    with pytest.raises(ValueError, match=r"^no clip was measured by both systems$"):
        paired({"c1": clip()}, {"c2": clip()}, resamples=QUICK, seed=0)
