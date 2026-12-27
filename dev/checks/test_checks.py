# ruff: noqa: PT009, PT027 - stdlib unittest without pytest; approval in lint-suppressions.toml
"""Behavioral tests for check dispatch and the inherited host lock."""

import os
import shlex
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
        self.assertEqual(
            check.select(["docs/guide.md", "client/README.md"], None), ["lint-conflict-markers"]
        )
        self.assertEqual(check.select(None, None), list(check.CHECKS))
        self.assertNotIn("lint-shell", check.select(["dev/a.py"], None))
        self.assertIn("lint-client-deps", check.select(["client/a.rs"], None))
        self.assertIn("lint-client-deps", check.select(["client/Cargo.lock"], None))
        self.assertIn("lint-workflows", check.select([".github/workflows/ci.yml"], None))
        self.assertIn("lint-conflict-markers", check.select(["docs/a.md"], None))
        self.assertIn("lint-conflict-markers", check.select(["client/a.rs"], None))
        self.assertIn("lint-client", check.select(["client/a.rs"], None))
        self.assertNotIn("lint-server", check.select(["client/a.rs"], None))
        self.assertIn("lint-server", check.select(["dev/a.py"], None))
        self.assertIn("lint-shell", check.select(["fake-snap/dev/prepare.sh"], None))
        self.assertEqual(check.select(["Makefile"], None), list(check.CHECKS))
        self.assertEqual(check.select(["new-component/code.c"], None), list(check.CHECKS))
        self.assertEqual(
            check.select([], "lint-server,lint-client"), ["lint-server", "lint-client"]
        )
        with self.assertRaisesRegex(ValueError, "unknown check.*typo"):
            check.select(None, "typo")

    def test_ci_input_selection(self):
        for gate, path in (
            ("test-dev", "client/myna-graphs/src/graph_store.rs"),
            ("test-dev", "client/myna-graphs/schemas/graphs.schema.json"),
            ("test-dev", "client/myna-graphs/tests/fixtures/v1.json"),
            ("lint-client", "client/myna-diarization/src/lib.rs"),
            ("lint-shell", "client/myna-config/build/probe.sh"),
            ("lint-shell", "server/native/engine/build.sh"),
            ("lint-shell", "install/install.sh"),
            ("test-dev", "install/systemd/user/myna-text.socket.in"),
            ("lint-client-deps", "client/myna-config/src/main.rs"),
        ):
            with self.subTest(path=path):
                self.assertIn(gate, check.select([path], None))

    def test_git_changes_include_old_new_deleted_and_untracked(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)

            def git(*args):
                return subprocess.run(  # noqa: S603 - trusted test fixture; approval in lint-suppressions.toml
                    ["git", *args],  # noqa: S607 - resolved from PATH; approval in lint-suppressions.toml
                    cwd=root,
                    check=True,
                    capture_output=True,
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
        result = subprocess.run(  # noqa: S603 - invokes local check runner; approval in lint-suppressions.toml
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
            result = subprocess.run(  # noqa: S603 - invokes local check runner; approval in lint-suppressions.toml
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
                child = subprocess.Popen(  # noqa: S603 - invokes local lock wrapper; approval in lint-suppressions.toml
                    [*command, sys.executable, "-c", "print('acquired', flush=True)"],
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
            nested = subprocess.run(  # noqa: S603 - invokes local lock wrapper; approval in lint-suppressions.toml
                [*command, *command, sys.executable, "-c", "print('nested')"],
                check=False,
                env=env,
                capture_output=True,
                text=True,
                timeout=5,
            )
            self.assertEqual(nested.returncode, 0, nested.stderr)
            self.assertEqual(nested.stdout.strip(), "nested")
            failure = subprocess.run(  # noqa: S603 - invokes local lock wrapper; approval in lint-suppressions.toml
                [*command, sys.executable, "-c", "raise SystemExit(9)"],
                check=False,
                env=env,
            )
            self.assertEqual(failure.returncode, 9)
            invalid_marker = subprocess.run(  # noqa: S603 - invokes local lock wrapper; approval in lint-suppressions.toml
                [*command, sys.executable, "-c", "print('marker')"],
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
        result = subprocess.run(  # noqa: S603 - invokes local check runner; approval in lint-suppressions.toml
            [*command, "--all", "--list"], check=False, capture_output=True, text=True
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.splitlines(), list(check.CHECKS))
        # Explicit selection works without a valid base, including in hooks.
        result = subprocess.run(  # noqa: S603 - invokes local check runner; approval in lint-suppressions.toml
            [*command, "--staged", "--base", "absent", "--only", "test-dev", "--list"],
            check=False,
            capture_output=True,
            text=True,
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.strip(), "test-dev")

    def test_inherited_lock_rejects_symlink_and_nonregular_file(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            regular = root / "regular"
            regular.touch()
            symlink = root / "symlink"
            symlink.symlink_to(regular)
            fifo = root / "fifo"
            os.mkfifo(fifo)
            for path in (symlink, fifo):
                with self.subTest(path=path):
                    fd = os.open(path, os.O_RDWR | os.O_NONBLOCK)
                    try:
                        result = subprocess.run(  # noqa: S603 - invokes local lock wrapper; approval in lint-suppressions.toml
                            [sys.executable, str(ROOT / "dev/checks/heavy.py"), "--", "true"],
                            env=dict(
                                os.environ, MYNA_HEAVY_LOCK=str(path), MYNA_HEAVY_LOCK_FD=str(fd)
                            ),
                            pass_fds=(fd,),
                            capture_output=True,
                            text=True,
                            check=False,
                            timeout=5,
                        )
                        self.assertEqual(result.returncode, 2, result.stderr)
                        self.assertIn("cannot open heavy-build lock", result.stderr)
                    finally:
                        os.close(fd)

    def test_lock_errors_are_actionable(self):
        with tempfile.TemporaryDirectory() as tmp:
            result = subprocess.run(  # noqa: S603 - invokes local lock wrapper; approval in lint-suppressions.toml
                [sys.executable, str(ROOT / "dev/checks/heavy.py"), "--", "true"],
                check=False,
                env=dict(os.environ, MYNA_HEAVY_LOCK=tmp),
                capture_output=True,
                text=True,
            )
            self.assertEqual(result.returncode, 2)
            self.assertIn("MYNA_HEAVY_LOCK", result.stderr)
            self.assertIn("cannot open", result.stderr)


class MakeWiringTests(unittest.TestCase):
    def run_make(self, root, target, *variables):
        return subprocess.run(  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
            [  # noqa: S607 - resolved from PATH; approval in lint-suppressions.toml
                "make",
                "--no-print-directory",
                "-f",
                str(ROOT / "Makefile"),
                target,
                f"HEAVY={shlex.quote(sys.executable)} "
                f"{shlex.quote(str(ROOT / 'dev/checks/heavy.py'))} --",
                *variables,
            ],
            cwd=root,
            env=dict(os.environ, MYNA_HEAVY_LOCK=str(root / "lock")),
            capture_output=True,
            text=True,
            check=False,
            timeout=10,
        )

    def script(self, path, body):
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text("#!/bin/bash\nset -eu\n" + body)
        path.chmod(0o755)

    def test_coverage_suites_overlap(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            workshop = root / "workshop"
            self.script(
                workshop,
                """
name=$3
other=cov
[ "$name" != cov ] || other=py-cov
touch "$name.started"
for ((i=0; i<100; i++)); do
    if [ -f "$other.started" ]; then
        [ ! -f "$name.fail" ] || exit 7
        exit 0
    fi
    sleep .02
done
echo "suites did not overlap" >&2
exit 1
""",
            )
            for failing in (None, "cov", "py-cov"):
                with self.subTest(failing=failing):
                    for marker in root.glob("*.started"):
                        marker.unlink()
                    for marker in root.glob("*.fail"):
                        marker.unlink()
                    if failing:
                        (root / f"{failing}.fail").touch()
                    result = self.run_make(
                        root,
                        "coverage-gate",
                        "MAKE=true",
                        f"WS={workshop} run myna",
                    )
                    if failing:
                        self.assertNotEqual(result.returncode, 0, result.stdout + result.stderr)
                    else:
                        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_only_what_fills_the_machine_takes_the_lock(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            timed = root / "timed"
            self.script(
                timed,
                """
[ -n "${MYNA_HEAVY_LOCK_FD:-}" ] && echo locked || echo unlocked
printf '%s\\n' "$*"
""",
            )
            self.script(root / "myna-config-deb/build-source.sh", 'printf ".\\n"\n')
            for target, extra, label, lock in (
                ("fmt-client", [], "workshop run myna fmt", "unlocked"),
                ("lint-shell", [], "workshop run myna shell-lint", "unlocked"),
                ("test-extension", [], "workshop run myna-shell gjs-test", "unlocked"),
                (
                    "build-deb",
                    [],
                    "sbuild --build-dir=.",
                    "locked",
                ),
                ("test-noble", [], "workshop run myna-noble", "unlocked"),
                ("spread", ["-o", "spread-build"], ".cache/spread/spread", "locked"),
                ("spread-example", ["-o", "spread-build"], ".cache/spread/spread", "locked"),
            ):
                with self.subTest(target=target):
                    result = self.run_make(root, target, f"TIMED={timed}", *extra)
                    self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                    self.assertEqual(result.stdout.splitlines()[-2], lock)
                    self.assertTrue(result.stdout.splitlines()[-1].startswith(label), result.stdout)

    def test_e2e_preserves_quoted_arguments(self):
        with tempfile.TemporaryDirectory(prefix="myna 'quoted ") as tmp:
            root = Path(tmp)
            timed = root / "timed"
            self.script(timed, 'exec "$@"\n')
            self.script(root / "e2e-tests/vm/provision.sh", 'printf "provision:%s\\n" "$@"\n')
            self.script(root / "e2e-tests/run-suite.sh", 'printf "suite:%s\\n" "$@"\n')
            result = self.run_make(
                root,
                "e2e",
                f"TIMED={shlex.quote(str(timed))}",
                "E2E_RELEASE=noble",
                "E2E_DESKTOP=gnome",
                "E2E_ARGS=--option 'two words'",
                'SUITES="suite name"',
            )
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            self.assertIn("suite:two words\n", result.stdout)
            self.assertIn("suite:suite name\n", result.stdout)


if __name__ == "__main__":
    unittest.main()
