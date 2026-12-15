"""Unit tests for dev/lint_suppressions.py."""

from __future__ import annotations

import io
import unittest
from contextlib import redirect_stderr, redirect_stdout
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest.mock import patch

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
        assert len(found) == 2
        assert found[0].lints == ("clippy::unwrap_used",)
        assert "#42" in found[0].reason
        assert found[1].lints == ("dead_code",)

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
        assert len(bad) == 1
        assert bad[0][1] == ["clippy::unwrap_used"]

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
            assert ls.check_repo(root, cfg) == []

            (root / "client" / "crate_a" / "src" / "bad.rs").write_text(
                '#[expect(clippy::unwrap_used, reason = "no issue")]\nfn g() {}\n',
                encoding="utf-8",
            )
            problems = ls.check_repo(root, cfg)
            assert len(problems) == 1
            assert "client/crate_a/src/bad.rs:1" in problems[0]


class TestPythonSuppressions(unittest.TestCase):
    def test_comments_only_and_codes(self) -> None:
        found = ls.parse_python(
            's = "# noqa: S101"\n'
            "assert True  # noqa: S101, S603 - see #42\n"
            "x = value  # type: ignore[attr-defined] - adapter API\n"
            "# noqa\n"
            "# type: ignore\n"
        )
        assert [s.line for s in found] == [2, 3, 4, 5]
        assert found[0].lints == ("S101", "S603")
        assert found[1].lints == ("type:attr-defined",)
        assert found[2].lints == ("*",)
        assert found[3].lints == ("type:*",)

    def test_noqa_keyword_is_case_insensitive_like_ruff(self) -> None:
        found = ls.parse_python("assert True  # NOQA: S101\n# ruff: NoQa: S603\n")
        assert [s.lints for s in found] == [("S101",), ("S603",)]
        assert len(ls.unapproved(found, {"S"})) == 2

    def test_ruff_directive_variants_cannot_bypass_audit(self) -> None:
        for comment, codes in (
            ("# flake8: noqa", ("*",)),
            ("# RUFF: noqa: S101", ("S101",)),
            ("# noqa: E501, s101", ("E501", "S101")),
            # Ruff needs no comma between codes, nor anything at all.
            ("# noqa: E501 S101", ("E501", "S101")),
            ("# noqa:E501\tS101", ("E501", "S101")),
            ("# noqa: E501S101", ("E501", "S101")),
            ("# noqa: E501,, S101", ("E501", "S101")),
            ("# ruff: noqa: E501 S101", ("E501", "S101")),
        ):
            with self.subTest(comment=comment):
                found = ls.parse_python(comment + "\n")
                assert [s.lints for s in found] == [codes]
                assert len(ls.unapproved(found, {"S"})) == 1

    def test_python_approval_requires_a_nonempty_rationale(self) -> None:
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "dev").mkdir()
            cfg = root / "dev/lint-suppressions.toml"
            for rationale in ("", 'why = ""\n', 'why = "  "\n'):
                with self.subTest(rationale=rationale):
                    cfg.write_text(
                        '[python]\nlints = ["S"]\n'
                        '[[python.approved]]\npath = "dev/ok.py"\n'
                        'lint = "S603"\n' + rationale
                    )
                    problems = ls.check_repo(root, cfg)
                    assert len(problems) == 1
                    assert "rationale" in problems[0]
            cfg.write_text(
                '[python]\nlints = ["S"]\n'
                '[[python.approved]]\npath = "dev/ok.py"\n'
                'lint = "S603"\nwhy = "Fixed argv, no shell"\n'
            )
            assert ls.check_repo(root, cfg) == []

    def test_family_and_blanket_suppressions_require_approval(self) -> None:
        found = ls.parse_python(
            "assert True  # noqa: S101 - see #42\n"
            "call()  # noqa: S603\n"
            "value  # type: ignore[attr-defined]\n"
            "# noqa\n"
            "# type: ignore\n"
        )
        bad = ls.unapproved(found, {"S", "type:*"}, {"S603"})
        assert [s.line for s, _ in bad] == [3, 4, 5]

    def test_unguarded_codes_and_type_issues(self) -> None:
        found = ls.parse_python(
            "value  # type: ignore[attr-defined] - tracked in #73\n"
            "call()  # noqa: E501\n"
            "# ruff: noqa: S603 - fixed argv\n"
            "# noqa: S101 - temporary\n"
        )
        bad = ls.unapproved(found, {"S603", "type:*"})
        assert [s.line for s, _ in bad] == [3]
        assert ls.unapproved(found, {"S603", "type:*"}, {"S603"}) == []

    def test_blankets_do_not_cross_tool_namespaces(self) -> None:
        found = ls.parse_python("# noqa\n# type: ignore\n")
        bad = ls.unapproved(found, {"S603", "type:attr-defined"})
        assert [codes for _, codes in bad] == [["S603"], ["type:attr-defined"]]

    def test_multiple_type_codes_remain_individually_guarded(self) -> None:
        found = ls.parse_python("value  # type: ignore[attr-defined, assignment]\n")
        bad = ls.unapproved(found, {"type:*"}, {"type:attr-defined"})
        assert bad[0][1] == ["type:assignment"]

    def test_cli_reports_failures_and_success(self) -> None:
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "dev").mkdir()
            (root / "server").mkdir()
            (root / "dev/lint-suppressions.toml").write_text('[python]\nlints = ["S"]\n')
            source = root / "server/example.py"
            source.write_text("assert True  # noqa: S101\n")
            stdout, stderr = io.StringIO(), io.StringIO()
            with patch.object(ls, "__file__", str(root / "dev/lint_suppressions.py")):
                with redirect_stdout(stdout), redirect_stderr(stderr):
                    assert ls.main() == 1
                assert "server/example.py:1" in stdout.getvalue()
                assert "1 unapproved suppression" in stderr.getvalue()
                source.write_text("assert True  # noqa: S101 - tracked in #42\n")
                stdout = io.StringIO()
                with redirect_stdout(stdout):
                    assert ls.main() == 0
                assert "Rust and Python suppressions approved" in stdout.getvalue()

    def test_repo_audits_server_and_dev_not_virtualenv(self) -> None:
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            for directory in ("server/src", "server/.venv", "dev"):
                (root / directory).mkdir(parents=True)
            cfg = root / "dev/lint-suppressions.toml"
            cfg.write_text(
                '[python]\npaths = ["server", "dev"]\n'
                'lints = ["S", "type:*"]\n'
                '[[python.approved]]\npath = "dev/ok.py"\n'
                'lint = "S603"\nwhy = "fixed argv, no shell"\n'
            )
            for name in ("server/src/bad.py", "server/.venv/skip.py", "dev/ok.py"):
                (root / name).write_text("call()  # noqa: S603\n")
            problems = ls.check_repo(root, cfg)
            assert len(problems) == 1
            assert "server/src/bad.py:1" in problems[0]


if __name__ == "__main__":
    unittest.main()
