"""Unit tests for dev/lint_suppressions.py."""

from __future__ import annotations

import unittest
from pathlib import Path
from tempfile import TemporaryDirectory

import lint_suppressions as ls


class TestLintSuppressions(unittest.TestCase):
    def test_parses_expect_and_cfg_attr_with_reason(self) -> None:
        src = """
#[expect(clippy::unwrap_used, reason = "tracked in #42")]
fn a() {}

#[cfg_attr(test, expect(dead_code, reason = "only tests use stub"))]
fn b() {}

// #[allow(unsafe_code)]
fn commented_out() {}
"""
        found = ls.parse_rust(src)
        self.assertEqual(len(found), 2)
        self.assertEqual(found[0].lints, ("clippy::unwrap_used",))
        self.assertIn("#42", found[0].reason)
        self.assertEqual(found[1].lints, ("dead_code",))

    def test_flags_unapproved_without_issue_and_accepts_issue_or_approval(self) -> None:
        src = """
#[expect(clippy::unwrap_used, reason = "temporary")]
fn bad() {}

#[expect(clippy::unwrap_used, reason = "see #123")]
fn with_issue() {}

#[expect(unsafe_code, reason = "FFI")]
fn approved_site() {}
"""
        found = ls.parse_rust(src)
        bad = ls.unapproved(found, {"clippy::unwrap_used", "unsafe_code"}, {"unsafe_code"})
        self.assertEqual(len(bad), 1)
        self.assertEqual(bad[0][1], ["clippy::unwrap_used"])

    def test_check_repo_respects_exempt_and_approved(self) -> None:
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "client" / "crate_a" / "src").mkdir(parents=True)
            (root / "client" / "crate_a" / "tests").mkdir(parents=True)
            (root / "dev").mkdir(parents=True)
            cfg = root / "dev" / "lint-suppressions.toml"
            cfg.write_text(
                "[rust]\n"
                'lints = ["unsafe_code", "clippy::unwrap_used"]\n'
                'exempt = ["client/*/tests/**"]\n'
                "[[rust.approved]]\n"
                'path = "client/crate_a/src/ok.rs"\n'
                'lint = "unsafe_code"\n',
                encoding="utf-8",
            )
            (root / "client" / "crate_a" / "src" / "ok.rs").write_text(
                '#[expect(unsafe_code, reason = "ok")]\nfn f() {}\n',
                encoding="utf-8",
            )
            (root / "client" / "crate_a" / "tests" / "t.rs").write_text(
                '#[expect(clippy::unwrap_used, reason = "test")]\nfn t() {}\n',
                encoding="utf-8",
            )
            self.assertEqual(ls.check_repo(root, cfg), [])

            (root / "client" / "crate_a" / "src" / "bad.rs").write_text(
                '#[expect(clippy::unwrap_used, reason = "no issue")]\nfn g() {}\n',
                encoding="utf-8",
            )
            problems = ls.check_repo(root, cfg)
            self.assertEqual(len(problems), 1)
            self.assertIn("client/crate_a/src/bad.rs:1", problems[0])


if __name__ == "__main__":
    unittest.main()
