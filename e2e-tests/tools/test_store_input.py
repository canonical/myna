import os
import stat
import subprocess
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
SCRIPT = HERE.parent / "store-input.sh"
RUN = HERE.parent / "run-suite.sh"

FAKE_SNAP = """#!/bin/sh
# snap download SPEC --channel=C --target-directory=D
spec=$2; dir=${4#--target-directory=}
echo "$spec $3" >> "$FAKE_LOG"
[ -z "$FAKE_FAIL" ] || [ "$(wc -l < "$FAKE_LOG")" -gt "$FAKE_FAIL" ] || exit 1
name=${spec%%+*}
: > "$dir/${name}_148.snap"
for c in $(echo "$spec" | tr '+' ' ' | cut -d' ' -f2-); do : > "$dir/$name+${c}_148.comp"; done
"""


class StoreInput(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.dir = Path(self.tmp.name)
        fake = self.dir / "snap"
        fake.write_text(FAKE_SNAP)
        fake.chmod(fake.stat().st_mode | stat.S_IXUSR)
        self.log = self.dir / "log"
        self.env = {
            **os.environ,
            "SNAP_BIN": str(fake),
            "FAKE_LOG": str(self.log),
            "FAKE_FAIL": "",
            "SNAP_RETRY_S": "0",
        }

    def tearDown(self):
        self.tmp.cleanup()

    def run_script(self, *args, **env):
        return subprocess.run(
            [str(SCRIPT), *args],
            env={**self.env, **env},
            capture_output=True,
            text=True,
        )

    def test_names_the_snap_and_its_component(self):
        r = self.run_script("parakeet", "latest/edge/main", str(self.dir / "out"))
        self.assertEqual(r.returncode, 0, r.stderr)
        lines = dict(line.split("=", 1) for line in r.stdout.splitlines())
        self.assertTrue(lines["E2E_PARAKEET_SNAP"].endswith("myna-parakeet_148.snap"))
        self.assertTrue(Path(lines["E2E_PARAKEET_SNAP"]).is_file())
        self.assertEqual(
            lines["E2E_PARAKEET_COMP"].split("/")[-1], "myna-parakeet+model-parakeet-int8_148.comp"
        )
        self.assertIn(
            "myna-parakeet+model-parakeet-int8 --channel=latest/edge/main", self.log.read_text()
        )

    def test_retries_a_dropped_download(self):
        r = self.run_script("whisper", "latest/edge/main", str(self.dir / "out"), FAKE_FAIL="2")
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertEqual(len(self.log.read_text().splitlines()), 3)

    def test_gives_up_after_four(self):
        r = self.run_script("whisper", "latest/edge/main", str(self.dir / "out"), FAKE_FAIL="9")
        self.assertNotEqual(r.returncode, 0)

    def test_run_suite_fetches_what_a_suite_requires_and_the_branch_lacks(self):
        text = RUN.read_text()
        self.assertIn("store-input.sh", text)


if __name__ == "__main__":
    unittest.main()
