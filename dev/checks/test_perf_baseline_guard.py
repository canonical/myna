# ruff: noqa: PT009 - stdlib unittest without pytest; approval in lint-suppressions.toml
"""The perf baseline names the language detector it was measured with.

A re-exported detector moves the export stamp in
``dev/language-detector/export_whisper_lid_onnx.py``; the gate then refuses to
judge a baseline measured with another one, so every night after the change is
"refused" until someone re-measures. The baseline carries the stamp of the
directory it was measured with, and this test fails a commit that moves one
without the other.
"""

import importlib.util
import json
import re
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
EXPORT = ROOT / "dev" / "language-detector" / "export_whisper_lid_onnx.py"
BASELINE = ROOT / "dev" / "perf-baseline-chug.json"


def export_stamp() -> str:
    source = EXPORT.read_text(encoding="utf-8")
    repo = re.search(r'^REPO = "([^"]+)"', source, re.M)
    revision = re.search(r'^REVISION = "([^"]+)"', source, re.M)
    suffix = re.search(r'^STAMP = f"\{REPO\}@\{REVISION\}([^"]*)"', source, re.M)
    if not (repo and revision and suffix):
        raise AssertionError("the export script's STAMP changed shape")
    return f"{repo[1]}@{revision[1]}{suffix[1]}"


class BaselineGuardTests(unittest.TestCase):
    def test_the_baseline_was_measured_with_the_detector_the_export_script_makes(self):
        guard = json.loads(BASELINE.read_text(encoding="utf-8"))["guard"]
        self.assertEqual(
            guard.get("stamp"),
            export_stamp(),
            "the export stamp moved: re-measure dev/perf-baseline-chug.json on chug"
            " (make perf-gate PERF_GATE_ARGS=--update-baseline) so its guard stamp follows",
        )

    def test_the_gate_stamps_a_guard_directory_with_the_revision_it_was_made_from(self):
        spec = importlib.util.spec_from_file_location("perf_gate", ROOT / "dev" / "perf_gate.py")
        if spec is None or spec.loader is None:
            raise AssertionError("dev/perf_gate.py cannot be loaded")
        gate = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(gate)
        with tempfile.TemporaryDirectory() as tmp:
            guard = Path(tmp) / "detector"
            guard.mkdir()
            (guard / "encoder.int8.onnx").write_bytes(b"weights")
            self.assertNotIn("stamp", gate.guard_stamp(guard))
            (guard / "UPSTREAM_REVISION").write_text("repo@rev+onnx9\n", encoding="utf-8")
            self.assertEqual(gate.guard_stamp(guard)["stamp"], "repo@rev+onnx9")


if __name__ == "__main__":
    unittest.main()
