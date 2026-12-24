#!/usr/bin/python3 -I
"""Tests for coverage-export-suites.py: python3 -I e2e-tests/tools/test_coverage_export_suites.py"""

import importlib.util
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("exp", HERE / "coverage-export-suites.py")
exp = importlib.util.module_from_spec(spec)
spec.loader.exec_module(exp)


class ExportTest(unittest.TestCase):
    def test_set_names(self):
        self.assertEqual(exp.set_name("e2e-resolute-6"), "gnome-resolute")
        self.assertEqual(exp.set_name("e2e-kde-stonking-12"), "kde-stonking")
        self.assertEqual(exp.set_name("e2e-xubuntu-noble-3"), "xubuntu-noble")
        self.assertIsNone(exp.set_name("screenshots-resolute-6"))
        self.assertIsNone(exp.set_name("inconclusive-kde-stonking-6"))

    def test_suite_names(self):
        self.assertEqual(exp.suite_name("resolute-dictation", "gnome-resolute"), "dictation")
        self.assertEqual(exp.suite_name("kde-stonking-setups", "kde-stonking"), "setups")
        self.assertEqual(
            exp.suite_name("xubuntu-noble-setups-lost-audio", "xubuntu-noble"), "setups"
        )
        self.assertIsNone(exp.suite_name("prepare-x", "gnome-noble"))

    def test_profiles_are_found_per_suite_and_set(self):
        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            for art, tag, suite in (
                ("e2e-resolute-2", "resolute", "setups"),
                ("e2e-kde-stonking-2", "kde-stonking", "setups"),
            ):
                prof = root / art / f"{tag}-{suite}" / "out" / "prof"
                prof.mkdir(parents=True)
                (prof / "1.profraw").write_text("x")
            (root / "screenshots-resolute-2").mkdir()
            want = [("gnome-resolute", "setups"), ("kde-stonking", "setups")]
            self.assertEqual(sorted(exp.jobs_of(root)), want)


if __name__ == "__main__":
    unittest.main()
