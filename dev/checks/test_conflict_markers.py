# ruff: noqa: PT009 - stdlib unittest without pytest; approval in lint-suppressions.toml
"""The conflict-marker gate names a half-resolved file and leaves titles alone."""

import unittest

import conflict_markers

SEVEN = 7


class ConflictMarkerTests(unittest.TestCase):
    def test_a_conflict_is_named_with_its_lines(self):
        text = f"a\n{'<' * SEVEN} ours\nb\n{'=' * SEVEN}\nc\n{'>' * SEVEN} theirs\n"
        found = conflict_markers.findings("f.yml", text)
        self.assertEqual([f.split(":")[1] for f in found], ["2", "4", "6"])

    def test_a_diff3_base_marker_is_named(self):
        text = f"{'|' * SEVEN} parent of abc\nx\n"
        self.assertEqual(len(conflict_markers.findings("f", text)), 1)

    def test_a_title_underline_is_not_a_conflict(self):
        self.assertEqual(conflict_markers.findings("f.rst", f"Title\n{'=' * SEVEN}\ntext\n"), [])

    def test_a_marker_not_at_the_line_start_is_not_one(self):
        self.assertEqual(
            conflict_markers.findings("f", f"  {'<' * SEVEN} x\necho '{'>' * SEVEN}'\n"), []
        )

    def test_the_tree_has_none(self):
        self.assertEqual(conflict_markers.main(), 0)


if __name__ == "__main__":
    unittest.main()
