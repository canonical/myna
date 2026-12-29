"""Every packaging of the int8 Parakeet bundle ships the encoder's weights beside its graph."""

from __future__ import annotations

import importlib.util
import json
import sys
from pathlib import Path
from types import ModuleType
from typing import Any

import pytest

pytestmark = pytest.mark.repo_tree

REPO_ROOT = Path(__file__).resolve().parents[2]
FETCH = REPO_ROOT / "dev" / "parakeet" / "fetch_parakeet_onnx.py"


@pytest.fixture
def fetcher() -> ModuleType:
    spec = importlib.util.spec_from_file_location("fetch_parakeet_onnx_under_test", FETCH)
    assert spec is not None
    assert spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    return module


def test_staging_externalizes_the_encoder_after_the_install(
    fetcher: ModuleType, monkeypatch: pytest.MonkeyPatch, tmp_path: Path
) -> None:
    calls: list[str] = []

    def install(*_: Any, name: str, **__: Any) -> Path:
        calls.append("install")
        path = tmp_path / name
        path.mkdir()
        return path

    def run(command: list[str], **_: Any) -> None:
        calls.append("externalize")
        assert command[-2] == str(fetcher.EXTERNALIZE)
        assert command[-1] == str(tmp_path / "model")

    monkeypatch.setattr(fetcher.fetch, "install", install)
    monkeypatch.setattr(fetcher.subprocess, "run", run)
    assert fetcher.stage(tmp_path / "model") == tmp_path / "model"
    assert calls == ["install", "externalize"]


def test_staging_a_converted_bundle_touches_nothing(
    fetcher: ModuleType, monkeypatch: pytest.MonkeyPatch, tmp_path: Path
) -> None:
    (tmp_path / fetcher.ENCODER_DATA).write_bytes(b"weights")

    def fail(*_: Any, **__: Any) -> None:
        raise AssertionError("a converted bundle is staged again")

    monkeypatch.setattr(fetcher.fetch, "installed", lambda *_: True)
    monkeypatch.setattr(fetcher.fetch, "install", fail)
    monkeypatch.setattr(fetcher.subprocess, "run", fail)
    assert fetcher.stage(tmp_path) == tmp_path


def test_a_bundle_whose_encoder_still_holds_its_weights_is_staged_again(
    fetcher: ModuleType, tmp_path: Path
) -> None:
    artifact = fetcher.registry.load()[fetcher.ARTIFACT]
    assert not fetcher.converted(artifact, tmp_path)


def test_the_flatpak_model_extension_externalizes_with_locked_wheels() -> None:
    manifest = (REPO_ROOT / "flatpak" / "model-parakeet-int8.yaml").read_text(encoding="utf-8")
    assert manifest.index("externalize_encoder.py model") < manifest.index("cp -r model/.")
    assert "--no-index" in manifest
    sources = json.loads(
        (REPO_ROOT / "flatpak" / "model-parakeet-int8-sources.json").read_text(encoding="utf-8")
    )
    wheels = [s["url"].rsplit("/", 1)[1] for s in sources if s["dest"] == "tool-wheels"]
    assert any(w.startswith("onnx-") for w in wheels)
    assert all(s["sha256"] for s in sources)
