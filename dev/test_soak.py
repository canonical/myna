# ruff: noqa: PT009 - stdlib unittest without pytest; approval in lint-suppressions.toml
"""The soak's reader flags a process that grows and spares one that does not."""

import os
import unittest

import perf_session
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


class SampleTests(unittest.TestCase):
    def test_this_process_is_sampled_with_its_descriptors_and_threads(self):
        row = soak_sample.sample(os.getpid())
        self.assertIsNotNone(row)
        self.assertGreater(row["rss_kb"], 0)
        self.assertGreater(row["fds"], 2)
        self.assertGreaterEqual(row["threads"], 1)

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
