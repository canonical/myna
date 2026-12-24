# ruff: noqa: PT009 - stdlib unittest without pytest; approval in lint-suppressions.toml
"""The kb-links gate names a path the tree lacks and spares what it should."""

import tempfile
import unittest
from pathlib import Path

import kb_links

INDEX = {
    "client/myna-core/src/lease.rs",
    "client/myna-config/src/app/mod.rs",
    "client/myna-control/AGENTS.md",
    "client/myna-config/AGENTS.md",
    "dev/check.sh",
}


def scan(text: str, doc: str = "client/myna-control/AGENTS.md") -> list[tuple[int, str]]:
    with tempfile.TemporaryDirectory() as tmp:
        path = Path(tmp) / "doc.md"
        path.write_text(text)
        return kb_links.scan(INDEX, doc, path)


class KbLinksTests(unittest.TestCase):
    def test_a_missing_path_is_named_with_its_line(self):
        self.assertEqual(scan("fine\nsee `client/gone/src/x.rs`\n"), [(2, "client/gone/src/x.rs")])

    def test_a_tail_a_directory_and_a_line_suffix_resolve(self):
        text = "`lease.rs` `src/app/` `client/myna-core/src/lease.rs:12` `dev/check.sh`\n"
        self.assertEqual(scan(text), [])

    def test_relative_links_resolve_from_the_document(self):
        self.assertEqual(scan("[a](../myna-config/AGENTS.md)\n"), [])
        self.assertEqual(scan("[a](../nope/AGENTS.md)\n"), [(1, "../nope/AGENTS.md")])

    def test_urls_globs_fences_and_plain_words_are_skipped(self):
        text = (
            "[x](https://example.org/a.rs) `src/*.rs` `<id>/x.rs` `plain` `~/a.sh`\n"
            "```\n`client/gone/x.rs`\n```\n"
        )
        self.assertEqual(scan(text), [])

    def test_untracked_run_output_is_not_a_missing_path(self):
        self.assertEqual(scan("`out/field.json` `.run/artifacts/`\n"), [])

    def test_the_tree_has_no_broken_path(self):
        names = kb_links.tracked(kb_links.ROOT)
        index = set(names)
        broken = [
            f"{doc}:{number}: {token}"
            for doc in kb_links.documents(names)
            for number, token in kb_links.scan(index, doc, kb_links.ROOT / doc)
        ]
        self.assertEqual(broken, [])


if __name__ == "__main__":
    unittest.main()
