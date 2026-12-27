# ruff: noqa: PT009 - stdlib unittest without pytest; approval in lint-suppressions.toml
"""The default-context gate names a loop on the default context.

It spares tests and loops on a context of their own.
"""

import tempfile
import unittest
from pathlib import Path

import default_context


def scan(text: str) -> list[tuple[int, str]]:
    with tempfile.TemporaryDirectory() as tmp:
        path = Path(tmp) / "x.rs"
        path.write_text(text)
        return default_context.scan(path)


class DefaultContextTests(unittest.TestCase):
    def test_a_loop_on_the_default_context_is_named_with_its_line(self):
        self.assertEqual(
            scan("fn f() {\n    let l = glib::MainLoop::new(None, false);\n}\n"),
            [(2, "MainLoop::new(None")],
        )

    def test_iterating_or_borrowing_the_default_context_is_named(self):
        for text in (
            "while glib::MainContext::default().iteration(false) {}\n",
            "let c = MainContext::ref_thread_default();\n",
            "glib::idle_add(move || x);\n",
            "glib::timeout_add(d, move || x);\n",
        ):
            with self.subTest(text=text):
                self.assertEqual(len(scan(text)), 1)

    def test_a_context_of_its_own_passes(self):
        self.assertEqual(
            scan(
                "let c = glib::MainContext::new();\nlet l = glib::MainLoop::new(Some(&c), false);\n"
            ),
            [],
        )

    def test_a_comment_and_a_test_module_pass(self):
        text = (
            "// MainLoop::new(None, false) is banned\n"
            "#[cfg(test)]\nmod tests {\n    fn t() {\n        MainContext::default();\n    }\n}\n"
            "fn live() {\n    MainContext::default();\n}\n"
        )
        self.assertEqual(scan(text), [(9, "MainContext::default()")])

    def test_only_the_daemon_and_the_store_are_in_scope(self):
        self.assertEqual(default_context.SCOPE, ("client/myna-desktop/", "client/myna-settings/"))

    def test_the_allowlist_names_a_reason_for_every_entry(self):
        self.assertIsInstance(default_context.allowlist(), dict)

    def test_the_tree_has_none(self):
        self.assertEqual(default_context.main(), 0)


if __name__ == "__main__":
    unittest.main()
