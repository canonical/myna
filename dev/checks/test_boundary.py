# ruff: noqa: PT009 - stdlib unittest without pytest; approval in lint-suppressions.toml
"""The boundary gate catches snap knowledge in code and spares what is exempt."""

import tempfile
import unittest
from pathlib import Path

import boundary


def hits(path: str, text: str) -> list[int]:
    return [number for number, _ in boundary.scan(path, text)]


class BoundaryTests(unittest.TestCase):
    def test_rust_strings_are_caught_and_comments_are_not(self):
        text = (
            "// reads SNAP_USER_COMMON\n/// /var/snap/x\n"
            'let a = std::env::var("SNAP_USER_COMMON");\n'
            'let b = "/snap/bin/myna";\nlet c = r#"snap run myna"#;\n/* modelctl */ let d = 1;\n'
        )
        self.assertEqual(hits("a.rs", text), [3, 4, 5])

    def test_python_strings_are_caught_and_docstrings_are_not(self):
        text = (
            '"""Reads $SNAP_NAME."""\n\ndef f():\n    """modelctl"""\n    # /snap/x\n'
            '    return os.environ["SNAP_NAME"]\n'
        )
        self.assertEqual(hits("a.py", text), [6])

    def test_js_strings_are_caught_and_comments_are_not(self):
        text = "// snap run\nconst a = 'snap run myna.hud';\n"
        self.assertEqual(hits("a.js", text), [2])

    def test_identifiers_and_plain_words_pass(self):
        self.assertEqual(hits("a.rs", 'const SNAP: u64 = 1;\nlet s = "snapshot";\n'), [])

    def test_exempt_paths(self):
        for path in (
            "whisper-snap/snap/x.py",
            "client/myna-control/src/adapters/snap/store.rs",
            "server/src/myna/server/snap_adapter.py",
            "extensions/myna-shell/snapAdapter.js",
            "client/myna-control/tests/snap_packaging.rs",
        ):
            self.assertTrue(boundary.exempt(path), path)
        for path in ("client/myna-core/src/store.rs", "client/myna-control/src/snapshot.rs"):
            self.assertFalse(boundary.exempt(path), path)

    def test_planted_violation_is_found_and_an_adapter_copy_is_not(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            for rel in ("client/c/src/lib.rs", "client/c/src/adapters/snap/mod.rs"):
                (root / rel).parent.mkdir(parents=True, exist_ok=True)
                (root / rel).write_text('fn f() { let _ = std::env::var("SNAP_NAME"); }\n')
            found = boundary.violations(
                root, ["client/c/src/lib.rs", "client/c/src/adapters/snap/mod.rs"]
            )
            self.assertEqual(list(found), ["client/c/src/lib.rs"])

    def test_the_tree_is_clean_apart_from_the_allowlist(self):
        found = boundary.violations(boundary.ROOT, boundary.tracked())
        allowed = boundary.allowlist()
        self.assertEqual(sorted(set(found) - set(allowed)), [])
        self.assertEqual(sorted(set(allowed) - set(found)), [])


if __name__ == "__main__":
    unittest.main()
