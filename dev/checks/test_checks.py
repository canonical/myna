"""Behavioral tests for check dispatch and the inherited host lock."""

import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

import check
import heavy

ROOT = Path(__file__).resolve().parents[2]


class ChecksTests(unittest.TestCase):
    def test_selection(self):
        self.assertEqual(check.select([], None), [])
        self.assertEqual(check.select(["docs/guide.md", "client/README.md"], None), [])
        self.assertEqual(check.select(None, None), list(check.CHECKS))
        self.assertNotIn("lint-shell", check.select(["dev/a.py"], None))
        self.assertNotIn("lint-client-deps", check.select(["client/a.rs"], None))
        self.assertIn("lint-client-deps", check.select(["client/Cargo.lock"], None))
        self.assertIn(
            "lint-workflows", check.select([".github/workflows/ci.yml"], None)
        )
        self.assertIn("lint-client", check.select(["client/a.rs"], None))
        self.assertNotIn("lint-server", check.select(["client/a.rs"], None))
        self.assertIn("lint-server", check.select(["dev/a.py"], None))
        self.assertIn("lint-shell", check.select(["fake-snap/dev/prepare.sh"], None))
        self.assertEqual(check.select(["Makefile"], None), list(check.CHECKS))
        self.assertEqual(
            check.select(["new-component/code.c"], None), list(check.CHECKS)
        )
        self.assertEqual(
            check.select([], "lint-server,lint-client"), ["lint-server", "lint-client"]
        )
        with self.assertRaisesRegex(ValueError, "unknown check.*typo"):
            check.select(None, "typo")

    def test_git_changes_include_old_new_deleted_and_untracked(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)

            def git(*args):
                return subprocess.run(
                    ["git", *args], cwd=root, check=True, capture_output=True
                )

            git("init", "-q")
            git("config", "user.email", "test@example.org")
            git("config", "user.name", "Test")
            (root / "old name.py").write_text("a")
            (root / "delete.rs").write_text("a")
            git("add", ".")
            git("commit", "-qm", "initial")
            git("mv", "old name.py", "new name.py")
            (root / "delete.rs").unlink()
            (root / "untracked.sh").write_text("a")
            self.assertEqual(
                set(check.changed_files(root, "staged", "HEAD")),
                {"old name.py", "new name.py"},
            )
            self.assertEqual(
                set(check.changed_files(root, "changed", "HEAD")),
                {"old name.py", "new name.py", "delete.rs", "untracked.sh"},
            )
            with self.assertRaisesRegex(ValueError, "cannot compare.*missing-ref"):
                check.changed_files(root, "changed", "missing-ref")

    def test_cli_reports_unknown_and_failed_gate(self):
        result = subprocess.run(
            [sys.executable, str(ROOT / "dev/checks/check.py"), "--only", "typo"],
            check=False,
            capture_output=True,
            text=True,
        )
        self.assertEqual(result.returncode, 2)
        self.assertIn("unknown check", result.stderr)
        with tempfile.TemporaryDirectory() as tmp:
            fake = Path(tmp) / "make"
            fake.write_text("#!/bin/sh\nexit 7\n")
            fake.chmod(0o755)
            env = dict(os.environ, PATH=tmp + os.pathsep + os.environ["PATH"])
            result = subprocess.run(
                [
                    sys.executable,
                    str(ROOT / "dev/checks/check.py"),
                    "--only",
                    "lint-server",
                ],
                check=False,
                env=env,
                capture_output=True,
                text=True,
            )
            self.assertEqual(result.returncode, 1)
            self.assertIn("FAIL lint-server (exit 7)", result.stderr)
            self.assertIn("--only lint-server", result.stderr)

    def test_lock_serializes_and_supports_nested_exec(self):
        with tempfile.TemporaryDirectory() as tmp:
            lock = Path(tmp) / "heavy.lock"
            env = dict(os.environ, MYNA_HEAVY_LOCK=str(lock))
            command = [sys.executable, str(ROOT / "dev/checks/heavy.py"), "--"]
            with heavy.HeavyLock(lock):
                child = subprocess.Popen(
                    command + [sys.executable, "-c", "print('acquired', flush=True)"],
                    env=env,
                    stdout=subprocess.PIPE,
                    stderr=subprocess.PIPE,
                    text=True,
                )
                import select

                ready = select.select([child.stderr], [], [], 5)[0]
                self.assertTrue(ready, "child did not report lock contention")
                waiting = child.stderr.readline()
                self.assertIn("waiting", waiting)
                self.assertFalse(select.select([child.stdout], [], [], 0.1)[0])
            out, err = child.communicate(timeout=5)
            self.assertEqual(child.returncode, 0, err)
            self.assertEqual(out.strip(), "acquired")
            nested = subprocess.run(
                command + command + [sys.executable, "-c", "print('nested')"],
                check=False,
                env=env,
                capture_output=True,
                text=True,
                timeout=5,
            )
            self.assertEqual(nested.returncode, 0, nested.stderr)
            self.assertEqual(nested.stdout.strip(), "nested")
            failure = subprocess.run(
                command + [sys.executable, "-c", "raise SystemExit(9)"],
                check=False,
                env=env,
            )
            self.assertEqual(failure.returncode, 9)
            invalid_marker = subprocess.run(
                command + [sys.executable, "-c", "print('marker')"],
                check=False,
                env=dict(env, MYNA_HEAVY_LOCK_FD="99999"),
                capture_output=True,
                text=True,
                timeout=5,
            )
            self.assertEqual(invalid_marker.returncode, 0, invalid_marker.stderr)
            self.assertEqual(invalid_marker.stdout.strip(), "marker")
            self.assertEqual(lock.stat().st_mode & 0o777, 0o666)
            with heavy.HeavyLock(lock):
                pass

    def test_cli_all_and_staged_list(self):
        command = [sys.executable, str(ROOT / "dev/checks/check.py")]
        result = subprocess.run(
            command + ["--all", "--list"], check=False, capture_output=True, text=True
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.splitlines(), list(check.CHECKS))
        # Explicit selection works without a valid base, including in hooks.
        result = subprocess.run(
            command + ["--staged", "--base", "absent", "--only", "test-dev", "--list"],
            check=False,
            capture_output=True,
            text=True,
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.strip(), "test-dev")

    def test_lock_errors_are_actionable(self):
        with tempfile.TemporaryDirectory() as tmp:
            result = subprocess.run(
                [sys.executable, str(ROOT / "dev/checks/heavy.py"), "--", "true"],
                check=False,
                env=dict(os.environ, MYNA_HEAVY_LOCK=tmp),
                capture_output=True,
                text=True,
            )
            self.assertEqual(result.returncode, 2)
            self.assertIn("MYNA_HEAVY_LOCK", result.stderr)
            self.assertIn("cannot open", result.stderr)


if __name__ == "__main__":
    unittest.main()
