"""dev/perf_gate.py: what counts as a regression, and how the numbers are read."""

from __future__ import annotations

import json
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
        "anon_peak_mb": 2000.0,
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
    assert got["anon_peak_mb"] == 1234.0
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


GREEN_ROW = {
    "host": "chug",
    "rev": "goodrev",
    "breaches": [],
    "when": "2026-12-26T03:00:00",
    "label": "goodrev",
    "metrics": {},
}


def test_breaches_come_as_data_naming_journey_and_metric():
    now = {"batch": {**BASE["batch"], "anon_peak_mb": 2800.0}}
    (found,) = perf_gate.breach_list(now, BASE)
    assert (found["journey"], found["metric"]) == ("batch", "anon_peak_mb")
    assert found["baseline"] == 2000.0
    assert found["growth"] == pytest.approx(0.4)
    assert perf_gate.describe(found) == perf_gate.compare(now, BASE)[0]


def test_the_guard_stamp_names_the_probe_beside_the_detector(tmp_path):
    guard = tmp_path / "detector"
    guard.mkdir()
    (guard / "encoder.onnx").write_bytes(b"a")
    assert "probe" not in perf_gate.guard_stamp(guard)
    (guard / "language-probe.json").write_text('{"stamp": "enc+probe1-abc"}', encoding="utf-8")
    assert perf_gate.guard_stamp(guard)["probe"] == "enc+probe1-abc"


def test_the_guard_stamp_follows_the_detector_files_not_the_directory(tmp_path):
    old, new = tmp_path / "lid", tmp_path / "lid2"
    for d, body in ((old, b"30 s"), (new, b"10 s")):
        d.mkdir()
        (d / "encoder.onnx").write_bytes(body)
    assert perf_gate.guard_stamp(old) == perf_gate.guard_stamp(old)
    assert perf_gate.guard_stamp(old)["sha256"] != perf_gate.guard_stamp(new)["sha256"]
    assert perf_gate.guard_stamp(Path("none")) == {"model": "none"}


def test_the_first_bad_range_starts_at_the_last_green_run_of_this_host():
    history = [
        {"host": "chug", "rev": "aaa", "breaches": []},
        {"host": "other", "rev": "bbb", "verdict": "ok", "breaches": []},
        {"host": "chug", "rev": "ccc", "verdict": "red", "breaches": ["x"]},
        {"host": "chug", "rev": "ddd", "breaches": ["y"]},
    ]
    assert perf_gate.last_green(history, "chug", "eee") == "aaa"
    assert perf_gate.last_green(history, "chug", "aaa") is None
    assert perf_gate.last_green([], "chug", "eee") is None


def _run(tmp_path, monkeypatch, current, baseline, guard_dir):
    """main() with the measuring stubbed out: what verdict and result it writes."""
    monkeypatch.setattr(perf_gate, "preflight", lambda *_: True)
    monkeypatch.setattr(perf_gate, "corpus", lambda *_: None)
    monkeypatch.setattr(perf_gate, "binaries", lambda *_: tmp_path)
    monkeypatch.setattr(perf_gate, "journey", lambda *_a, **_k: current)
    monkeypatch.setattr(perf_gate.socketlib, "gethostname", lambda: "chug")

    class _Server:
        def __init__(self, *_a, **_k):
            pass

        def stop(self):
            pass

    monkeypatch.setattr(perf_gate, "Server", _Server)
    base = tmp_path / "baseline.json"
    base.write_text(json.dumps(baseline))
    result = tmp_path / "result.json"
    code = perf_gate.main(
        [
            "--tree", str(tmp_path), "--rev", "newrev", "--journeys", "batch",
            "--baseline", str(base), "--history", str(tmp_path / "h.jsonl"),
            "--guard-model", str(guard_dir), "--result", str(result),
        ]
    )  # fmt: skip
    return code, json.loads(result.read_text())


def test_a_red_run_writes_its_result_with_the_bad_range(tmp_path, monkeypatch):
    guard = tmp_path / "lid"
    guard.mkdir()
    (guard / "encoder.onnx").write_bytes(b"x")
    (tmp_path / "h.jsonl").write_text(json.dumps(GREEN_ROW) + "\n")
    bad = {**BASE["batch"], "anon_peak_mb": 2800.0}
    baseline = {
        "host": "chug",
        "rev": "base",
        "guard": perf_gate.guard_stamp(guard),
        "memory_metric": perf_gate.MEMORY_METRIC,
        "metrics": BASE,
    }
    code, res = _run(tmp_path, monkeypatch, bad, baseline, guard)
    assert code == 1
    assert res["status"] == "red"
    assert res["first_bad_range"] == "goodrev..newrev"
    assert res["breaches"][0]["metric"] == "anon_peak_mb"


def test_a_changed_guard_model_refuses_instead_of_reading_as_drift(tmp_path, monkeypatch):
    guard = tmp_path / "lid"
    guard.mkdir()
    (guard / "encoder.onnx").write_bytes(b"10 s")
    stale = {"model": "lid", "sha256": "0123456789abcdef"}
    code, res = _run(
        tmp_path,
        monkeypatch,
        BASE["batch"],
        {"host": "chug", "guard": stale, "memory_metric": perf_gate.MEMORY_METRIC, "metrics": BASE},
        guard,
    )
    assert code == 3
    assert res["status"] == "refused"
    assert "not code drift" in res["reason"]
    assert not (tmp_path / "h.jsonl").exists()


def test_a_baseline_with_another_memory_metric_refuses(tmp_path, monkeypatch):
    guard = tmp_path / "lid"
    guard.mkdir()
    (guard / "encoder.onnx").write_bytes(b"x")
    baseline = {
        "host": "chug",
        "guard": perf_gate.guard_stamp(guard),
        "metrics": BASE,
    }
    code, res = _run(tmp_path, monkeypatch, BASE["batch"], baseline, guard)
    assert code == 3
    assert res["status"] == "refused"
    assert "memory rows" in res["reason"]


def test_dictation_sessions_are_judged_by_whether_the_detector_ran():
    reps = [
        {"latencies": [0.09], "cpu_s": 4.6, "listened": 1.0},
        {"latencies": [0.07], "cpu_s": 2.5, "listened": 0.0},
        {"latencies": [0.05], "cpu_s": 2.4, "listened": 0.0},
        {"latencies": [0.11], "cpu_s": 4.4, "listened": 1.0},
    ]
    got = perf_gate.by_mode(reps)
    assert got["listened_share"] == 0.5
    assert got["latency_median_listened"] == pytest.approx(0.10)
    assert got["latency_median_skipped"] == pytest.approx(0.06)
    assert got["session_cpu_s_listened"] == pytest.approx(4.5)
    assert got["session_cpu_s_skipped"] == pytest.approx(2.45)
    assert perf_gate.by_mode([{"latencies": [0.1], "cpu_s": 1.0}]) == {}
    only_skipped = perf_gate.by_mode([{"latencies": [0.1], "cpu_s": 1.0, "listened": 0.0}])
    assert "latency_median_listened" not in only_skipped


def test_a_gated_session_is_recorded_by_how_it_met_the_detector():
    modes = [("gated_skip", 0.05, 2.4), ("gated_skip", 0.07, 2.6), ("listened_after", 0.30, 4.0)]
    reps = [
        {
            "latencies": [lat],
            "cpu_s": cpu,
            "listened": float(mode == "listened_after"),
            "mode": mode,
        }
        for mode, lat, cpu in modes
    ]
    got = perf_gate.by_mode(reps)
    assert got["gated_skip_share"] == pytest.approx(2 / 3)
    assert got["listened_beside_share"] == 0.0
    assert got["latency_median_gated_skip"] == pytest.approx(0.06)
    assert got["session_cpu_s_listened_after"] == pytest.approx(4.0)
    assert "latency_median_listened_beside" not in got
    assert perf_gate.session_mode(False, True, False) == "listened_after"
    assert perf_gate.session_mode(True, False, False) == "listened_beside"
    assert perf_gate.session_mode(False, False, True) == "gated_skip"
    assert perf_gate.session_mode(False, False, False) == "skipped"


def test_the_clients_cpu_split_and_switches_are_recorded_per_audio_second():
    rep = {
        "latencies": [0.2],
        "audio_s": 30.0,
        "cpu_s": 30.0,
        "instructions": 1e9,
        "context_switches": 10.0,
        "wall_s": 31.0,
        "client_cpu_s": 0.2,
        "client_instructions": 4e8,
        "client_memory_mb": 10.0,
        "client_user_s": 0.15,
        "client_system_s": 0.05,
        "client_voluntary_switches": 600.0,
        "client_involuntary_switches": 30.0,
    }
    out = perf_gate.summarise([rep], 1.0)
    assert out["client_system_cpu_s_per_audio_s"] == pytest.approx(0.05 / 30)
    assert out["client_voluntary_switches_per_audio_s"] == pytest.approx(20.0)
    assert out["client_involuntary_switches_per_audio_s"] == pytest.approx(1.0)
    assert "client_user_cpu_s_per_audio_s" not in perf_gate.THRESHOLDS


def test_the_daemons_blocking_waits_are_judged_so_a_wakeup_regression_is_red():
    base = {"dictation-streaming": {"client_voluntary_switches_per_audio_s": 131.8}}
    near = {"dictation-streaming": {"client_voluntary_switches_per_audio_s": 144.5}}
    bad = {"dictation-streaming": {"client_voluntary_switches_per_audio_s": 176.7}}
    assert perf_gate.compare(near, base) == []
    (breach,) = perf_gate.compare(bad, base)
    assert breach.startswith("dictation-streaming client_voluntary_switches_per_audio_s")


def _fleurs(tmp_path: Path, clips: int, seconds: float) -> Path:
    import wave

    src = tmp_path / "fleurs"
    (src / "audio").mkdir(parents=True)
    items = []
    for i in range(clips):
        with wave.open(str(src / f"audio/c{i}.wav"), "wb") as w:
            w.setnchannels(1)
            w.setsampwidth(2)
            w.setframerate(16000)
            w.writeframes(b"\x01\x00" * int(16000 * seconds))
        items.append(
            {
                "id": f"c{i}",
                "path": f"audio/c{i}.wav",
                "text": f"clip {i}",
                "duration_seconds": seconds,
                "language": "en",
                "category": "read",
            }
        )
    (src / "manifest.json").write_text(json.dumps({"clips": items}))
    return src


def _seconds(path: Path) -> float:
    import wave

    with wave.open(str(path)) as w:
        return w.getnframes() / w.getframerate()


def test_the_dictation_corpus_has_a_clip_under_the_batch_arm_point_and_one_over(tmp_path):
    got = perf_gate.corpus(_fleurs(tmp_path, 8, 5.0), tmp_path / "out", 8, 10.0)

    assert _seconds(got.dictation_short) == 15.0
    assert _seconds(got.dictation) == 30.0
    assert _seconds(got.dictation_short) < 30.0 <= _seconds(got.dictation)


def test_an_old_corpus_without_the_short_dictation_clip_is_rebuilt(tmp_path):
    src = _fleurs(tmp_path, 8, 5.0)
    first = perf_gate.corpus(src, tmp_path / "out", 8, 10.0)
    first.dictation_short.unlink()

    again = perf_gate.corpus(src, tmp_path / "out", 8, 10.0)

    assert again.dictation_short.exists()


def test_both_dictation_batch_rows_are_judged_and_run_on_the_batch_server():
    assert perf_gate.JUDGED["dictation-batch"] == perf_gate.JUDGED["dictation-batch-long"]
    assert "dictation-batch-long" in perf_gate.JOURNEYS
    assert "dictation-batch-long" in perf_gate.CLIENT_JOURNEYS
