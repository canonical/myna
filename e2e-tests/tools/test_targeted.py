#!/usr/bin/python3 -I
"""Tests for targeted.py: python3 -I e2e-tests/tools/test_targeted.py"""

import importlib.util
import json
import sys
import unittest
from pathlib import Path

sys.dont_write_bytecode = True
HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("targeted", HERE / "targeted.py")
targeted = importlib.util.module_from_spec(spec)
spec.loader.exec_module(targeted)


def job(name, conclusion="success", status="completed"):
    return {"name": name, "conclusion": conclusion, "status": status}


class PlanTest(unittest.TestCase):
    def test_a_suite_runs_in_its_own_shard_on_every_pair_it_is_for(self):
        shard = targeted.read_suites()["transcribe"]["shard"]
        out = targeted.plan("transcribe", "")
        self.assertEqual(json.loads(out["shard"]), [str(shard)])
        self.assertEqual(int(out["jobs"]), 6)

    def test_targets_narrow_the_pairs_and_exclude_the_rest(self):
        out = targeted.plan("transcribe", "gnome:noble kde:resolute")
        self.assertEqual(int(out["jobs"]), 2)
        excluded = {(e["desktop"], e["release"]) for e in json.loads(out["exclude"])}
        self.assertEqual(excluded, {("gnome", "resolute"), ("kde", "noble")})

    def test_a_suite_for_other_desktops_adds_no_job_on_these(self):
        suites = targeted.read_suites()
        kde_only = next(n for n, i in suites.items() if i["desktops"] == ["kde"])
        with self.assertRaises(SystemExit):
            targeted.plan(kde_only, "gnome:noble")

    def test_unknown_suites_and_pairs_are_refused(self):
        for names, where in (
            ("nope", ""),
            ("transcribe", "gnome:focal"),
            ("transcribe", "kde:noble"),
        ):
            with self.assertRaises(SystemExit):
                targeted.plan(names, where)


class JudgeTest(unittest.TestCase):
    def setUp(self):
        self.shard = targeted.read_suites()["transcribe"]["shard"]
        self.red = job(f"e2e / e2e (resolute, {self.shard})", "failure")
        self.base = [
            job("deb / build"),
            self.red,
            job("e2e / e2e-result", "failure"),
            job("ready-result", "failure"),
        ]
        self.files = ["e2e-tests/suites/transcribe.sh"]

    def test_a_run_red_only_in_the_suites_shard_counts_with_a_targeted_rerun(self):
        ok, why = targeted.judge(self.base, "transcribe", "", self.files)
        self.assertTrue(ok, why)

    def test_a_red_job_outside_the_suites_shard_does_not(self):
        base = self.base + [job("e2e / e2e (noble, 99)", "failure")]
        ok, _ = targeted.judge(base, "transcribe", "", self.files)
        self.assertFalse(ok)

    def test_a_failed_build_does_not(self):
        base = self.base + [job("deb / build", "failure")]
        ok, why = targeted.judge(base, "transcribe", "", self.files)
        self.assertFalse(ok, why)

    def test_any_e2e_script_or_tool_may_change_but_not_the_image_or_the_product(self):
        for fine in (
            "e2e-tests/suites/lib.sh",
            "e2e-tests/tools/shot-driver.py",
            "e2e-tests/tools/dictation-lib.sh",
            "e2e-tests/suites/setups.sh",
        ):
            ok, why = targeted.judge(self.base, "transcribe", "", self.files + [fine])
            self.assertTrue(ok, why)
        for bad in ("client/myna-core/src/lib.rs", "e2e-tests/vm/provision.sh", "server/src/x.py"):
            ok, _ = targeted.judge(self.base, "transcribe", "", self.files + [bad])
            self.assertFalse(ok, bad)

    def test_a_run_still_going_does_not(self):
        ok, _ = targeted.judge(
            self.base + [job("native", None, "in_progress")], "transcribe", "", self.files
        )
        self.assertFalse(ok)


if __name__ == "__main__":
    unittest.main()
