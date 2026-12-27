#!/usr/bin/python3 -I
"""Tests for image.sh pull: python3 -I e2e-tests/tools/test_image_pull.py"""

import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

sys.dont_write_bytecode = True
IMAGE_SH = Path(__file__).resolve().parent.parent / "vm" / "image.sh"

ORAS = """#!/bin/bash
case "$1 $2" in
"manifest fetch") [ -n "$FAKE_MANIFEST" ] && echo "$FAKE_MANIFEST" ;;
"blob fetch")
    if [ "$4" = - ]; then
        n=$(cat "$STATE/vm-fetches" 2>/dev/null || echo 0)
        echo $((n + 1)) > "$STATE/vm-fetches"
        [ "$n" -ge "$HANGS" ] || sleep 600
    fi
    [ "$4" = - ] && echo blob || tar -cf "$4" -T /dev/null
    ;;
esac
"""

LXC = """#!/bin/bash
case "$1" in
info) [ -e "$STATE/vm" ] ;;
import)
    # The volume exists from the start of an import, and an import that
    # finds one fails as LXD does.
    msg="Error: Create instance from backup: Cannot restore volume, already exists on target"
    [ ! -e "$STATE/volume" ] || { echo "$msg" >&2; exit 1; }
    touch "$STATE/volume"; cat > /dev/null; touch "$STATE/vm" ;;
delete) rm -f "$STATE/vm"; echo x >> "$STATE/deleted" ;;
storage) rm -f "$STATE/volume"; echo "$*" >> "$STATE/volume-deleted" ;;
profile) echo default ;;
query) echo '[{"name": "rig"}]' ;;
esac
"""


class PullTest(unittest.TestCase):
    def pull(self, hangs, manifest='{"layers": []}', attempts="2"):
        with tempfile.TemporaryDirectory() as d:
            state = Path(d)
            bindir = state / "bin"
            bindir.mkdir()
            for name, body in (("oras", ORAS), ("lxc", LXC)):
                (bindir / name).write_text(body)
                (bindir / name).chmod(0o755)
            env = {
                "PATH": f"{bindir}:{os.environ['PATH']}",
                "STATE": str(state),
                "HANGS": str(hangs),
                "E2E_SNAPD_CACHE": str(state / "cache"),
                "PULL_TIMEOUT_S": "2",
                "PULL_ATTEMPTS": attempts,
                "FAKE_MANIFEST": manifest,
            }
            run_dir = IMAGE_SH.parent.parent / ".run"
            run_dir.mkdir(exist_ok=True)
            r = subprocess.run(
                [str(IMAGE_SH), "pull", "--release", "noble", "--desktop", "gnome"],
                env=env,
                capture_output=True,
                text=True,
                timeout=60,
            )
            deleted = state / "volume-deleted"
            self.volume_calls = deleted.read_text() if deleted.exists() else ""
            return r, (state / "deleted").exists()

    MANIFEST = json.dumps(
        {
            "layers": [
                {"mediaType": "application/vnd.myna.e2e.vm.v1.tar+zstd", "digest": "sha256:a"},
                {"mediaType": "application/vnd.myna.e2e.snapd-cache.v1.tar", "digest": "sha256:b"},
            ]
        }
    )

    def test_a_killed_import_leaves_no_volume_for_the_retry_to_trip_on(self):
        r, _ = self.pull(hangs=1, manifest=self.MANIFEST)
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertNotIn("already exists", r.stderr)
        self.assertRegex(
            self.volume_calls, r"storage volume delete \S+ virtual-machine/myna-e2e-gnome-noble"
        )

    def test_a_hung_attempt_is_killed_and_retried(self):
        r, _ = self.pull(hangs=1, manifest=self.MANIFEST)
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertIn("pull attempt 1 failed", r.stderr)

    def test_every_attempt_hanging_fails_the_pull(self):
        r, _ = self.pull(hangs=99, manifest=self.MANIFEST)
        self.assertEqual(r.returncode, 1)
        self.assertIn("pull attempt 2 failed", r.stderr)

    def test_no_image_is_not_retried(self):
        r, _ = self.pull(hangs=0, manifest="")
        self.assertEqual(r.returncode, 1)
        self.assertNotIn("attempt", r.stderr)


if __name__ == "__main__":
    unittest.main()
