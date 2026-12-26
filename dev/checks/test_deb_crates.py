# ruff: noqa: PT009 - stdlib unittest without pytest; approval in lint-suppressions.toml
"""The deb-crates gate names a crate the source package lacks."""

import unittest

import deb_crates

REAL = deb_crates.SCRIPT.read_text()


class DebCratesTests(unittest.TestCase):
    def test_the_real_script_is_covered(self):
        self.assertEqual(deb_crates.missing(REAL), [])

    def test_a_path_dependency_that_is_not_archived_is_named(self):
        text = REAL.replace(" client/myna-clock", "")
        self.assertIn(
            "myna-platform-linux needs myna-clock, which build-source.sh does not archive",
            deb_crates.missing(text),
        )

    def test_a_crate_archived_but_not_a_member_is_named(self):
        text = REAL.replace('"myna-clock", ', "")
        self.assertIn(
            "myna-platform-linux needs myna-clock, which is not in the staged members",
            deb_crates.missing(text),
        )

    def test_the_gate_passes_on_the_tree(self):
        self.assertEqual(deb_crates.main(), 0)


if __name__ == "__main__":
    unittest.main()
