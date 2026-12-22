#!/usr/bin/python3 -I
"""Tests for balance-shards.py: python3 -I e2e-tests/tools/test_shards.py"""

import importlib.util
import re
import sys
import unittest
from pathlib import Path

sys.dont_write_bytecode = True
HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("balance_shards", HERE / "balance-shards.py")
balance = importlib.util.module_from_spec(spec)
spec.loader.exec_module(balance)

# What a shard may cost on any desktop, modelled; run-suite.sh's E2E_SHARDS and
# the suites' headers are what a re-balance changes.
LIMIT_S = 13.5 * 60


class ShardTest(unittest.TestCase):
    def setUp(self):
        self.suites = balance.read_suites()
        self.shards = int(
            re.search(r"E2E_SHARDS=(\d+)", (balance.HERE / "run-suite.sh").read_text()).group(1)
        )

    def test_every_suite_names_a_shard_in_range(self):
        for name, info in self.suites.items():
            self.assertIsNotNone(info["shard"], name)
            self.assertIn(int(info["shard"].group(1)), range(1, self.shards + 1), name)

    def test_the_matrix_lists_every_shard(self):
        workflow = (balance.HERE.parent / ".github/workflows/e2e.yml").read_text()
        listed = re.search(
            r"shard: \$\{\{ fromJSON\(inputs.upgrade_channel && '\[\"1\"\]'"
            r" \|\| '(\[.*?\])'\) \}\}",
            workflow,
        )
        self.assertIsNotNone(listed, "the shard list in e2e.yml")
        self.assertEqual(
            listed.group(1),
            str([str(n) for n in range(1, self.shards + 1)]).replace("'", '"').replace(", ", ", "),
        )

    def test_no_shard_is_modelled_slower_than_the_limit(self):
        runs = balance.model(self.suites, balance.read_times())
        assign = {n: int(i["shard"].group(1)) for n, i in self.suites.items() if n in runs}
        worst = balance.worst(assign, self.shards, runs, self.suites)
        self.assertLessEqual(
            worst, LIMIT_S, f"{worst / 60:.1f} min: run tools/balance-shards.py --write"
        )


if __name__ == "__main__":
    unittest.main()
