"""dev/conf_po.py: the spoken-command tables survive a trip through PO."""

from __future__ import annotations

import sys
from pathlib import Path

import pytest

pytestmark = pytest.mark.repo_tree

REPO_ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO_ROOT / "dev"))

import conf_po

COMMANDS = REPO_ROOT / "client/myna-text/data/builtin/punctuation/commands"
TABLES = sorted(COMMANDS.glob("*.conf"))


def test_there_are_ten_tables() -> None:
    assert len(TABLES) == 10


@pytest.mark.parametrize("path", TABLES, ids=lambda p: p.stem)
def test_a_table_comes_back_byte_for_byte(path: Path) -> None:
    en = (COMMANDS / "en.conf").read_text(encoding="utf-8")
    text = path.read_text(encoding="utf-8")
    po = conf_po.to_po(text, path.stem, en)
    assert conf_po.from_po(po) == text


def test_a_translator_edit_changes_only_that_phrase() -> None:
    text = (COMMANDS / "fr.conf").read_text(encoding="utf-8")
    en = (COMMANDS / "en.conf").read_text(encoding="utf-8")
    first = next(line for line in text.splitlines() if line.startswith("nouvelle ligne"))
    po = conf_po.to_po(text, "fr", en)
    assert f"msgstr {conf_po.quote('nouvelle ligne')}" in po
    edited = po.replace(
        f"msgstr {conf_po.quote('nouvelle ligne')}", f"msgstr {conf_po.quote('à la ligne')}", 1
    )
    assert conf_po.from_po(edited) == text.replace(
        first, first.replace("nouvelle ligne", "à la ligne", 1), 1
    )


def test_other_languages_show_the_english_phrase() -> None:
    en = (COMMANDS / "en.conf").read_text(encoding="utf-8")
    po = conf_po.to_po((COMMANDS / "es.conf").read_text(encoding="utf-8"), "es", en)
    assert 'msgid "new line"' in po
