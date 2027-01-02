# ruff: noqa: PT009 - stdlib unittest without pytest; approval in lint-suppressions.toml
"""The soak's reader flags a process that grows and spares one that does not."""

import contextlib
import io
import json
import os
import tempfile
import unittest
from pathlib import Path

import ab_report
import perf_session
import soak_join
import soak_report
import soak_sample


def series(pid: int, comm: str, rss, hours: float = 4.0):
    """One row a minute for ``hours``, ``rss(minute)`` kB, flat descriptors."""
    return [
        {
            "t": m * 60.0,
            "pid": pid,
            "comm": comm,
            "rss_kb": rss(m),
            "fds": 20,
            "threads": 8,
            "sockets": 4,
        }
        for m in range(int(hours * 60))
    ]


class DriftTests(unittest.TestCase):
    def test_a_steady_process_is_not_over(self):
        rows = series(1, "steady", lambda m: 500_000 + (m % 7) * 100)
        table = soak_report.drift(rows, 1800, 1800, 0.05)
        self.assertTrue(table)
        self.assertFalse(any(row[-1] for row in table))

    def test_a_process_that_grows_ten_percent_is_over(self):
        rows = series(2, "leaky", lambda m: 500_000 + m * 400)
        over = [row for row in soak_report.drift(rows, 1800, 1800, 0.05) if row[-1]]
        self.assertEqual([row[2] for row in over], ["rss_kb"])

    def test_the_warm_up_is_not_counted(self):
        rows = series(3, "warm", lambda m: 900_000 if m < 20 else 500_000)
        self.assertFalse(any(row[-1] for row in soak_report.drift(rows, 1800, 1800, 0.05)))

    def test_a_process_seen_too_briefly_is_not_judged(self):
        self.assertEqual(
            soak_report.drift(series(4, "short", lambda m: 1, hours=1.0), 1800, 1800, 0.05),
            [],
        )

    def test_a_leaking_descriptor_count_is_over_but_two_more_is_not(self):
        leak = [dict(r, fds=20 + r["t"] // 600) for r in series(5, "fds", lambda m: 1000)]
        self.assertTrue(
            any(row[-1] and row[2] == "fds" for row in soak_report.drift(leak, 1800, 1800, 0.05))
        )
        wobble = [dict(r, fds=20 + (r["t"] > 7200)) for r in series(6, "ok", lambda m: 1000)]
        self.assertFalse(any(row[-1] for row in soak_report.drift(wobble, 1800, 1800, 0.05)))

    def test_a_daemon_that_records_in_the_sampled_phase_is_not_over(self):
        """Idle 32 descriptors, 51 while recording; the early window samples only
        idle and the late one mostly recording, as the 60 s sampler did against
        a 20 s session cycle."""
        rows = [
            dict(r, fds=32 if r["t"] < 7200 else (51 if r["t"] % 240 else 32))
            for r in series(7, "recorder", lambda m: 1000)
        ]
        self.assertFalse(any(row[-1] for row in soak_report.drift(rows, 1800, 1800, 0.05)))


class SampleTests(unittest.TestCase):
    def test_a_machine_row_has_load_and_names_the_cpus_the_process_ran_on(self):
        row = perf_session.machine_row(os.getpid())["machine"]
        self.assertEqual(len(row["load"]), 3)
        self.assertIn(str(min(int(c) for c in row["ran_on"])), row["ran_on"])
        self.assertIsInstance(row["temp_mc"], dict)

    def test_a_machine_row_is_not_a_process_row(self):
        with tempfile.TemporaryDirectory() as d:
            f = Path(d) / "samples.jsonl"
            f.write_text(json.dumps({"t": 1.0, **perf_session.machine_row(os.getpid())}) + "\n")
            self.assertEqual(soak_report.load(f), [])

    def test_this_process_is_sampled_with_its_descriptors_and_threads(self):
        row = soak_sample.sample(os.getpid())
        self.assertIsNotNone(row)
        self.assertGreater(row["rss_kb"], 0)
        self.assertGreater(row["fds"], 2)
        self.assertGreaterEqual(row["threads"], 1)

    def test_memory_is_split_into_anonymous_and_file_pages(self):
        row = soak_sample.sample(os.getpid())
        self.assertIsNotNone(row)
        self.assertGreater(row["rss_anon_kb"], 0)
        self.assertGreater(row["rss_file_kb"], 0)
        split = row["rss_anon_kb"] + row["rss_file_kb"]
        self.assertLessEqual(split, row["rss_kb"] + row["rss_kb"] // 50)

    def test_a_gone_process_is_none(self):
        self.assertIsNone(soak_sample.sample(2**22 + 12345))

    def test_a_tree_is_walked_from_its_root(self):
        self.assertIn(os.getpid(), soak_sample.descendants(os.getppid()))

    def test_a_process_is_found_by_its_runtime_dir(self):
        mine = os.environ.get("XDG_RUNTIME_DIR")
        if mine:
            self.assertIn(os.getpid(), soak_sample.in_runtime_dir(mine))
        self.assertEqual(soak_sample.in_runtime_dir("/nonexistent/runtime"), [])


class SettledTests(unittest.TestCase):
    def test_an_old_change_before_the_stop_is_not_the_final_text(self):
        """A long clip's text stops growing seconds before the stop, and the
        final text lands after it: the soak read that session as empty."""
        events = [(100.0, "a")]
        self.assertFalse(perf_session.settled(events, stopped=110.0, now=110.1))
        self.assertFalse(perf_session.settled(events, stopped=110.0, now=111.9))
        self.assertTrue(perf_session.settled(events, stopped=110.0, now=112.1))

    def test_a_change_after_the_stop_restarts_the_quiet(self):
        events = [(100.0, "a"), (110.5, "a b")]
        self.assertFalse(perf_session.settled(events, stopped=110.0, now=112.4))
        self.assertTrue(perf_session.settled(events, stopped=110.0, now=112.6))

    def test_an_empty_change_is_not_text(self):
        events = [(111.0, "")]
        self.assertFalse(perf_session.settled(events, stopped=110.0, now=113.5))
        events.append((114.0, "hello"))
        self.assertFalse(perf_session.settled(events, stopped=110.0, now=115.5))
        self.assertTrue(perf_session.settled(events, stopped=110.0, now=116.1))

    def test_no_text_yet_is_never_settled(self):
        self.assertFalse(perf_session.settled([], stopped=0.0, now=1000.0))


class EmptyClipTests(unittest.TestCase):
    def test_a_clip_that_reads_empty_is_named(self):
        import json
        import tempfile
        from pathlib import Path

        rows = [{"clip": "a.wav", "chars": 0}] * 9 + [{"clip": "a.wav", "chars": 5}]
        rows += [{"clip": "b.wav", "chars": 7}] * 10 + [{"error": "x"}]
        with tempfile.TemporaryDirectory() as d:
            path = Path(d) / "sessions.jsonl"
            path.write_text("\n".join(json.dumps(r) for r in rows))
            self.assertEqual(soak_report.empty_clips(path), [("a.wav", 9, 10)])


def write_segment(root: Path, name: str, rows: list[dict], hours: float = 4.0) -> Path:
    seg = root / name
    seg.mkdir()
    (seg / "samples.jsonl").write_text("".join(json.dumps(r) + "\n" for r in rows))
    (seg / "sessions.jsonl").write_text(json.dumps({"clip": "a.wav", "chars": 9}) + "\n")
    (seg / "segment.json").write_text(
        json.dumps(
            {
                "engine": "parakeet",
                "hours": hours,
                "warmup": 1800,
                "window": 1800,
                "commit": "c" * 40,
            }
        )
    )
    return seg


class JoinTests(unittest.TestCase):
    def test_segments_are_laid_end_to_end_with_their_own_pids(self):
        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            a = write_segment(root, "a", series(7, "server", lambda m: 500_000))
            b = write_segment(root, "b", series(7, "server", lambda m: 500_000))
            samples, sessions, metas = soak_join.join([a, b])
        self.assertEqual({r["pid"] for r in samples}, {10_000_007, 20_000_007})
        self.assertGreater(metas[1]["begin"], metas[0]["end"])
        self.assertEqual([json.loads(x)["segment"] for x in sessions], [1, 2])

    def test_a_leak_in_one_segment_is_not_hidden_by_a_flat_one(self):
        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            flat = write_segment(root, "flat", series(7, "server", lambda m: 500_000))
            leak = write_segment(root, "leak", series(7, "server", lambda m: 500_000 + m * 1000))
            out = root / "out"
            with contextlib.redirect_stdout(io.StringIO()) as shown:
                code = soak_join.main([str(flat), str(leak), "--out", str(out)])
            self.assertEqual(code, 1)
            self.assertEqual(shown.getvalue().count("<-- over"), 1)
            self.assertTrue((out / "samples.jsonl").exists())

    def test_flat_segments_are_green(self):
        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            segs = [
                write_segment(root, n, series(7, "server", lambda m: 500_000 + (m % 5) * 50))
                for n in "ab"
            ]
            with contextlib.redirect_stdout(io.StringIO()):
                self.assertEqual(soak_join.main([*map(str, segs), "--out", str(root / "out")]), 0)


def gate_run(root: Path, name: str, latency: float) -> None:
    (root / f"ab-{name}.json").write_text(
        json.dumps({"rev": name, "metrics": {"dictation-streaming": {"latency_median": latency}}})
    )


class AbTests(unittest.TestCase):
    def rows(self, a: list[float], b: list[float], min_delta: float = 0.05):
        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            for n, v in enumerate(a, 1):
                gate_run(root, f"A{n}", v)
            for n, v in enumerate(b, 1):
                gate_run(root, f"B{n}", v)
            return ab_report.compare(ab_report.load(root), min_delta)

    def test_a_clear_shift_is_beyond_noise(self):
        (row,) = self.rows([1.0, 1.02], [1.3, 1.31])
        self.assertTrue(row["beyond_noise"])
        self.assertAlmostEqual(row["delta"], 0.3, places=1)

    def test_interleaved_runs_are_within_noise(self):
        (row,) = self.rows([1.0, 1.3], [1.1, 1.25])
        self.assertFalse(row["beyond_noise"])

    def test_a_shift_under_the_floor_is_within_noise(self):
        (row,) = self.rows([1.0, 1.001], [1.02, 1.021])
        self.assertFalse(row["beyond_noise"])

    def test_runs_sort_by_number_not_by_text(self):
        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            for n in (1, 2, 10):
                gate_run(root, f"A{n}", float(n))
            gate_run(root, "B1", 1.0)
            runs = ab_report.load(Path(d))
        self.assertEqual(
            [r["dictation-streaming"]["latency_median"] for r in runs["A"]], [1.0, 2.0, 10.0]
        )


class AbSpreadTests(unittest.TestCase):
    def test_a_change_barely_over_the_spread_is_still_noise(self):
        rows = AbTests().rows([9.4, 8.25], [7.69, 7.63])
        self.assertFalse(rows[0]["beyond_noise"])
