"""What each speech snap declares (`speech.json`) is what its server answers."""

from __future__ import annotations

import json
from pathlib import Path

import pytest

from myna.testbed import funasr, nemotron, parakeet

ROOT = Path(__file__).resolve().parents[2]


@pytest.mark.parametrize(
    ("snap", "served"),
    [
        ("parakeet", parakeet.LANGUAGES),
        ("funasr", [code for code in funasr._LANGUAGES if code != "auto"]),
        ("nemotron", nemotron.MULTILINGUAL),
    ],
)
def test_a_snap_declares_the_languages_its_server_takes(snap: str, served) -> None:
    declared = json.loads((ROOT / f"{snap}-snap/speech.json").read_text(encoding="utf-8"))
    assert sorted(declared["languages"]) == sorted(served)


def test_indicconformer_declares_a_language_for_each_model_it_ships() -> None:
    snap = ROOT / "indicconformer-snap"
    declared = json.loads((snap / "speech.json").read_text(encoding="utf-8"))
    shipped = [path.parent.name.rpartition("-")[2] for path in snap.glob("models/*/model.yaml")]
    assert sorted(declared["languages"]) == sorted(shipped)
