"""dev/perf_gate.py: what counts as a regression, and how the numbers are read."""

from __future__ import annotations

import sys
from pathlib import Path

import pytest

pytestmark = pytest.mark.repo_tree

REPO_ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO_ROOT / "dev"))

import perf_gate

BASE = {
    "batch": {
        "latency_median": 0.2,
        "latency_p95": 0.3,
        "cpu_s_per_audio_s": 0.5,
        "instructions_per_audio_s": 1.0e9,
        "context_switches_per_audio_s": 400.0,
        "voluntary_switches_per_audio_s": 100.0,
        "memory_peak_mb": 2000.0,
    }
}


def test_a_run_equal_to_its_baseline_is_green():
    assert perf_gate.compare(BASE, BASE) == []


def test_growth_inside_the_threshold_is_green():
    now = {"batch": {**BASE["batch"], "instructions_per_audio_s": 1.09e9, "latency_median": 0.23}}
    assert perf_gate.compare(now, BASE) == []


def test_the_guard_regression_is_red_and_names_what_moved():
    now = {"batch": {**BASE["batch"], "latency_median": 0.73, "cpu_s_per_audio_s": 0.8}}
    out = perf_gate.compare(now, BASE)
    assert [line.split(":")[0] for line in out] == [
        "batch latency_median",
        "batch cpu_s_per_audio_s",
    ]
    assert "baseline 0.2" in out[0]
    assert "+265%" in out[0]


def test_preemption_noise_is_not_red_but_a_doubling_of_blocking_waits_is():
    noisy = {"batch": {**BASE["batch"], "context_switches_per_audio_s": 900.0}}
    assert perf_gate.compare(noisy, BASE) == []
    doubled = {"batch": {**BASE["batch"], "voluntary_switches_per_audio_s": 200.0}}
    (breach,) = perf_gate.compare(doubled, BASE)
    assert breach.startswith("batch voluntary_switches_per_audio_s")


def test_a_latency_too_small_to_measure_is_not_judged():
    base = {"batch": {"latency_median": 0.004}}
    assert perf_gate.compare({"batch": {"latency_median": 0.01}}, base) == []


def test_a_journey_without_a_baseline_is_skipped():
    assert perf_gate.compare({"file": {"rtf": 9.0}}, BASE) == []


def test_getting_faster_is_never_red():
    now = {"batch": {k: v / 2 for k, v in BASE["batch"].items()}}
    assert perf_gate.compare(now, BASE) == []


def test_percentile():
    assert perf_gate.percentile([1, 2, 3, 4, 5], 0.5) == 3
    assert perf_gate.percentile([1.0, 2.0], 0.95) == pytest.approx(1.95)


def test_the_repeats_collapse_into_per_audio_second_medians():
    reps = [
        {"latencies": [0.2, 0.3], "audio_s": 10.0, "cpu_s": 5.0, "instructions": 1e10,
         "context_switches": 100.0, "voluntary_switches": 40.0, "wall_s": 20.0},
        {"latencies": [0.2, 0.9], "audio_s": 10.0, "cpu_s": 7.0, "instructions": 3e10,
         "context_switches": 300.0, "voluntary_switches": 50.0, "wall_s": 20.0},
        {"latencies": [0.25, 0.3], "audio_s": 20.0, "cpu_s": 10.0, "instructions": 2e10,
         "context_switches": 200.0, "voluntary_switches": 90.0, "wall_s": 20.0},
    ]  # fmt: skip
    got = perf_gate.summarise(reps, 1234.0)
    assert got["cpu_s_per_audio_s"] == 0.5
    assert got["instructions_per_audio_s"] == 1e9
    assert got["context_switches_per_audio_s"] == 10.0
    assert got["voluntary_switches_per_audio_s"] == 4.5
    assert got["latency_median"] == pytest.approx(0.275)
    assert got["memory_peak_mb"] == 1234.0
    assert (got["clips"], got["repeats"]) == (2, 3)


def test_perf_stat_output_is_read_by_event():
    text = "3282373,,instructions,2299011,100.00,,\n0,,context-switches,2299011,100.00,,\n"
    assert perf_gate.parse_perf(text) == {"instructions": 3282373.0, "context-switches": 0.0}
    assert perf_gate.parse_perf("<not counted>,,instructions,0,0.00,,\n") == {}


def test_the_daemon_numbers_sit_beside_the_backends_and_are_judged_on_their_own():
    reps = [
        {"latencies": [0.3], "audio_s": 30.0, "cpu_s": 6.0, "instructions": 3e10,
         "context_switches": 600.0, "wall_s": 32.0, "client_cpu_s": 0.3,
         "client_instructions": 3e8, "client_memory_mb": 9.0},
        {"latencies": [0.32], "audio_s": 30.0, "cpu_s": 6.3, "instructions": 3e10,
         "context_switches": 600.0, "wall_s": 32.0, "client_cpu_s": 0.6,
         "client_instructions": 6e8, "client_memory_mb": 12.0},
    ]  # fmt: skip
    got = perf_gate.summarise(reps, 1700.0)
    assert got["client_cpu_s_per_audio_s"] == pytest.approx(0.015)
    assert got["client_instructions_per_audio_s"] == pytest.approx(1.5e7)
    assert got["client_memory_mb"] == 12.0
    base = {"dictation-batch": {**got}}
    slower_daemon = {"dictation-batch": {**got, "client_cpu_s_per_audio_s": 0.03}}
    assert perf_gate.compare(base, base) == []
    (breach,) = perf_gate.compare(slower_daemon, base)
    assert breach.startswith("dictation-batch client_cpu_s_per_audio_s")


def test_every_journey_has_judged_metrics_and_a_threshold_for_each():
    assert set(perf_gate.JOURNEYS) == set(perf_gate.JUDGED)
    for judged in perf_gate.JUDGED.values():
        assert set(judged) <= set(perf_gate.THRESHOLDS)


def test_a_session_without_daemon_numbers_still_summarises():
    reps = [
        {"latencies": [0.3], "audio_s": 3.0, "cpu_s": 1.0, "instructions": 1e9,
         "context_switches": 3.0, "wall_s": 3.0},
    ]  # fmt: skip
    assert "client_cpu_s_per_audio_s" not in perf_gate.summarise(reps, 1.0)
