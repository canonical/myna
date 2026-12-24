#!/usr/bin/python3 -I
"""Tests for coverage-redundancy.py: python3 -I e2e-tests/tools/test_coverage_redundancy.py"""

import importlib.util
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("cov_red", HERE / "coverage-redundancy.py")
cov = importlib.util.module_from_spec(spec)
spec.loader.exec_module(cov)


def lcov(*lines, file="a.rs"):
    body = "".join(f"DA:{n},{h}\n" for n, h in lines)
    return f"SF:{file}\n{body}end_of_record\n"


class RedundancyTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.dir = Path(self.tmp.name)
        self.addCleanup(self.tmp.cleanup)

    def write(self, name, text):
        (self.dir / name).write_text(text)

    def runs(self):
        return cov.read_dir(self.dir)

    def test_zero_hits_are_not_covered(self):
        self.write("gnome-noble.s.lcov", lcov((1, 3), (2, 0)))
        self.assertEqual(self.runs()[("gnome-noble", "s")], {("a.rs", 1)})

    def test_unique_lines_of_a_suite(self):
        self.write("gnome-noble.one.lcov", lcov((1, 1), (2, 1)))
        self.write("gnome-noble.two.lcov", lcov((2, 1), (3, 1)))
        lost = cov.per_suite(self.runs())
        self.assertEqual(lost["one"], {("a.rs", 1)})
        self.assertEqual(lost["two"], {("a.rs", 3)})

    def test_a_suite_covered_on_other_sets_loses_nothing(self):
        self.write("gnome-noble.s.lcov", lcov((1, 1)))
        self.write("gnome-resolute.s.lcov", lcov((1, 1)))
        self.assertEqual(cov.per_suite(self.runs())["s"], {("a.rs", 1)})
        runs = self.runs()
        drop = {("gnome-noble", "s")}
        self.assertEqual(cov.lost_if_removed(runs, drop), set())

    def test_desktop_only_lines(self):
        self.write("gnome-noble.s.lcov", lcov((1, 1), (2, 1)))
        self.write("kde-stonking.s.lcov", lcov((1, 1), (3, 1)))
        table = cov.per_suite_desktop(self.runs())
        self.assertEqual(table[("s", "gnome")], (1, 1))
        self.assertEqual(table[("s", "kde")], (1, 1))

    def test_greedy_orders_by_gain_and_finds_the_useless(self):
        self.write("gnome-noble.big.lcov", lcov((1, 1), (2, 1), (3, 1)))
        self.write("gnome-noble.part.lcov", lcov((2, 1)))
        self.write("gnome-noble.extra.lcov", lcov((4, 1)))
        order, total = cov.greedy(self.runs())
        self.assertEqual([s for s, _, _ in order], ["big", "extra", "part"])
        self.assertEqual([g for _, g, _ in order], [3, 1, 0])
        self.assertEqual(total, 4)

    def test_ready_minutes_use_the_sets_ready_runs(self):
        times = {"s": {"gnome": 60.0, "xubuntu": 60.0, "kde": 60.0}}
        self.assertEqual(cov.ready_minutes("s", times), 6.0)
        self.assertIsNone(cov.ready_minutes("none", times))

    def test_a_badly_named_file_is_refused(self):
        self.write("bad.lcov", lcov((1, 1)))
        with self.assertRaises(SystemExit):
            cov.read_dir(self.dir)


if __name__ == "__main__":
    unittest.main()
