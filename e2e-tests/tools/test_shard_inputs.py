#!/usr/bin/env python3
"""Tests for shard_inputs.py: python3 -I e2e-tests/tools/test_shard_inputs.py"""

import importlib.util
import os
import subprocess
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("shard_inputs", HERE / "shard_inputs.py")
si = importlib.util.module_from_spec(spec)
spec.loader.exec_module(si)


class ShardInputsTest(unittest.TestCase):
    def test_no_requires_needs_nothing(self):
        self.assertEqual(si.needed(["#!/usr/bin/env bash\n# shard: 3\n"]), [])

    def test_groups_come_out_in_a_fixed_order(self):
        texts = ["# requires: E2E_ZH_DIR\n", "# requires: E2E_NEMOTRON_COMP E2E_FUNASR_SNAP\n"]
        self.assertEqual(si.needed(texts), ["funasr", "nemotron", "zh"])

    def test_alternatives_count(self):
        text = "# requires: E2E_MYNA_DEB E2E_FUNASR_COMP|E2E_TEXT_SNAP\n"
        self.assertEqual(si.needed([text]), ["funasr"])

    def test_other_variables_need_no_store_input(self):
        self.assertEqual(si.needed(["# requires: E2E_TEXT_SNAP E2E_MYNA_DEB E2E_FAKE_SNAP\n"]), [])

    def test_the_real_suites_name_only_known_groups(self):
        want = {
            "backends": ["funasr", "nemotron"],
            "captions-chinese": ["funasr", "zh"],
            "dictation": [],
        }
        for suite, groups in want.items():
            self.assertEqual(si.needed([(si.SUITES / f"{suite}.sh").read_text()]), groups, suite)

    def ci_inputs(self, inputs, out):
        env = {**os.environ, "INPUTS": inputs}
        script = HERE.parent / "ci-inputs.sh"
        return subprocess.run(
            ["bash", str(script), "latest/edge", out],
            env=env,
            text=True,
            capture_output=True,
            timeout=60,
        )

    def test_a_shard_that_needs_nothing_fetches_and_prints_nothing(self):
        with tempfile.TemporaryDirectory() as out:
            r = self.ci_inputs("", out)
        self.assertEqual((r.returncode, r.stdout), (0, ""), r.stderr)

    def test_only_the_named_groups_are_printed(self):
        with tempfile.TemporaryDirectory() as out:
            for name in ("myna-funasr.snap", "myna-funasr+model-sensevoice.comp"):
                Path(out, name).write_text("x")
            r = self.ci_inputs("funasr", out)
        self.assertEqual(r.returncode, 0, r.stderr)
        want = [
            f"E2E_FUNASR_SNAP={Path(out) / 'myna-funasr.snap'}",
            f"E2E_FUNASR_COMP={Path(out) / 'myna-funasr+model-sensevoice.comp'}",
        ]
        self.assertEqual(r.stdout.split(), want)


if __name__ == "__main__":
    unittest.main()
