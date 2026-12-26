# ruff: noqa: PT009 - stdlib unittest without pytest; approval in lint-suppressions.toml
"""The clock-timers gate names a direct tokio timer and spares tests and myna_clock."""

import tempfile
import unittest
from pathlib import Path

import clock_timers


def scan(text: str) -> list[tuple[int, str]]:
    with tempfile.TemporaryDirectory() as tmp:
        path = Path(tmp) / "x.rs"
        path.write_text(text)
        return clock_timers.scan(path)


class ClockTimersTests(unittest.TestCase):
    def test_a_direct_sleep_is_named_with_its_line(self):
        self.assertEqual(
            scan("fn f() {\n    tokio::time::sleep(d).await;\n}\n"),
            [(2, "tokio::time::sleep")],
        )

    def test_every_timer_kind_is_named(self):
        for kind in ("timeout", "timeout_at", "sleep_until", "interval", "interval_at"):
            with self.subTest(kind=kind):
                self.assertEqual(len(scan(f"x = tokio::time::{kind}(a, b);\n")), 1)

    def test_an_import_of_a_timer_is_named(self):
        self.assertEqual(len(scan("use tokio::time::{Instant, timeout};\n")), 1)
        self.assertEqual(scan("use tokio::time::Instant;\n"), [])

    def test_the_clock_and_instants_pass(self):
        self.assertEqual(
            scan("myna_clock::sleep(d).await;\nlet t = tokio::time::Instant::now();\n"), []
        )

    def test_a_comment_passes(self):
        self.assertEqual(scan("// tokio::time::sleep is banned\n"), [])

    def test_a_test_module_passes_and_code_after_it_does_not(self):
        text = (
            "#[cfg(test)]\nmod tests {\n    fn t() {\n        tokio::time::sleep(d);\n    }\n}\n"
            "fn live() {\n    tokio::time::timeout(d, f);\n}\n"
        )
        self.assertEqual(scan(text), [(8, "tokio::time::timeout")])

    def test_a_test_file_is_skipped(self):
        for name in ("client/x/tests/a.rs", "client/x/src/tests.rs", "client/x/src/a_tests.rs"):
            with self.subTest(name=name):
                self.assertTrue(clock_timers.is_test_file(clock_timers.ROOT / name))

    def test_the_tree_has_none(self):
        self.assertEqual(clock_timers.main(), 0)


if __name__ == "__main__":
    unittest.main()
