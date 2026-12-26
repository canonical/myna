# ruff: noqa: PT009 - stdlib unittest without pytest; approval in lint-suppressions.toml
"""The Flatpak's crate sources are the ones Cargo.lock pins, and say so in the checked-in file."""

import importlib.util
import json
import sys
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]


def load():
    spec = importlib.util.spec_from_file_location("flatpak_sources", ROOT / "flatpak/sources.py")
    module = importlib.util.module_from_spec(spec)
    sys.modules["flatpak_sources"] = module
    spec.loader.exec_module(module)
    return module


class FlatpakSourcesTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        try:
            cls.sources = load()
        except ModuleNotFoundError as e:  # `packaging` is a developer-machine module
            raise unittest.SkipTest(str(e)) from e

    def test_the_checked_in_crate_sources_are_current(self):
        checked_in = (ROOT / "flatpak/cargo-sources.json").read_text()
        self.assertEqual(
            checked_in,
            self.sources.render(self.sources.cargo_sources()),
            "run flatpak/sources.py",
        )

    def test_every_crate_is_pinned_and_vendored_with_its_checksum(self):
        sources = json.loads((ROOT / "flatpak/cargo-sources.json").read_text())
        archives = [s for s in sources if s["type"] == "archive"]
        checksums = [s for s in sources if s.get("dest-filename") == ".cargo-checksum.json"]
        self.assertGreater(len(archives), 100)
        self.assertEqual(len(archives), len(checksums))
        for archive, checksum in zip(archives, checksums, strict=True):
            self.assertRegex(archive["sha256"], r"^[0-9a-f]{64}$")
            self.assertEqual(json.loads(checksum["contents"])["package"], archive["sha256"])
            self.assertEqual(archive["dest"], checksum["dest"])
