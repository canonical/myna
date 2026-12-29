# ruff: noqa: PT009 - stdlib unittest without pytest; approval in lint-suppressions.toml
"""The Flatpak's crate sources are the ones Cargo.lock pins, and say so in the checked-in file."""

import importlib.util
import json
import shutil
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

    def check_current(self, name, current):
        self.assertEqual((ROOT / "flatpak" / name).read_text(), self.sources.render(current), name)

    def test_the_checked_in_model_sources_start_with_the_registry_pin(self):
        for artifact in self.sources.ENGINES.values():
            expected = self.sources.model_sources(artifact)
            checked_in = json.loads((ROOT / "flatpak" / f"{artifact}-sources.json").read_text())
            self.assertEqual(checked_in[: len(expected)], expected, artifact)

    @unittest.skipUnless(shutil.which("uv"), "regenerating the wheel list runs uv")
    def test_the_checked_in_model_sources_are_current(self):
        for artifact in self.sources.ENGINES.values():
            self.check_current(f"{artifact}-sources.json", self.sources.artifact_sources(artifact))

    @unittest.skipUnless(shutil.which("uv"), "regenerating the wheel list runs uv")
    def test_the_checked_in_python_sources_are_current(self):
        for family in self.sources.ENGINES:
            self.check_current(f"python-{family}-sources.json", self.sources.python_sources(family))

    def test_every_model_file_is_pinned_by_the_registry_hash(self):
        for artifact in self.sources.ENGINES.values():
            for source in json.loads((ROOT / "flatpak" / f"{artifact}-sources.json").read_text()):
                self.assertRegex(source["sha256"], r"^[0-9a-f]{64}$")
                self.assertTrue(source["url"].startswith("https://"))

    def test_every_download_in_a_manifest_is_pinned_by_a_hash(self):
        for manifest in sorted((ROOT / "flatpak").glob("*.yaml")):
            lines = manifest.read_text().splitlines()
            for number, line in enumerate(lines):
                if line.strip().startswith("url:"):
                    self.assertIn("sha256:", lines[number + 1], f"{manifest.name}:{number + 1}")

    def test_the_manifests_name_the_commits_flatpak_pins_names(self):
        lines = (ROOT / "flatpak/pins").read_text().splitlines()
        pins = dict(line.split() for line in lines if line and line[0] != "#")
        for ref in pins:
            self.assertRegex(pins[ref], r"^[0-9a-f]{64}$", ref)
        for manifest in sorted((ROOT / "flatpak").glob("*.yaml")):
            text = manifest.read_text()
            runtime, sdk = pins["org.gnome.Platform//50"], pins["org.gnome.Sdk//50"]
            if manifest.name == "com.canonical.Myna.yaml":
                self.assertIn(f"runtime-commit: {runtime}\n", text, manifest.name)
            self.assertIn(f"sdk-commit: {sdk}\n", text, manifest.name)
