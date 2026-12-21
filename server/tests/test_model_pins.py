"""Every model artifact is pinned in the registry, and nothing restates its pins.

Unpinned, ``hf download <repo>`` resolves that repo's current ``main`` at fetch
time, so two machines, or one machine two months apart, pack different weights
into components labelled with the same snap version. The registry
(``myna.models``, ``data/*.json``) pins every download by sha256 and every
export by the checkpoint it is made from. The snaps' scripts read it and carry
no URL or checksum of their own; the export tools keep the checkpoint pins
they verify, and the tests below hold those to the registry's so a half-moved
pin cannot land.
"""

from __future__ import annotations

import re
from pathlib import Path

import pytest

from myna.models.registry import Artifact, load

# Reads the repository outside server/ (see [tool.mutmut] in pyproject.toml).
pytestmark = pytest.mark.repo_tree

REPO_ROOT = Path(__file__).resolve().parents[2]
SCRIPTS = [
    *sorted(
        p.relative_to(REPO_ROOT).as_posix() for p in REPO_ROOT.glob("*-snap/dev/download-models.sh")
    ),
    "dev/stage-models.py",
    "dev/parakeet/fetch_parakeet_onnx.py",
]


def _text(rel: str) -> str:
    return (REPO_ROOT / rel).read_text(encoding="utf-8")


def _registry() -> dict[str, Artifact]:
    return load()


@pytest.mark.parametrize("rel", SCRIPTS, ids=SCRIPTS)
def test_scripts_carry_no_url_or_checksum(rel: str) -> None:
    """The registry is the one place a model's URL or sha256 is written."""
    text = _text(rel)
    assert not re.search(r"https?://huggingface|https?://github|[0-9a-f]{64}", text), (
        f"{rel} restates a URL or checksum: read it from the registry"
    )
    assert not re.search(r"^\s*(sha256|url|pin|revision)=", text, re.M), f"{rel} declares a pin"


def test_every_download_is_pinned_by_sha256_over_https() -> None:
    for artifact in _registry().values():
        if artifact.kind != "download":
            continue
        assert artifact.files, artifact.id
        for f in artifact.files:
            assert re.fullmatch(r"[0-9a-f]{64}", f.sha256), (artifact.id, f.name)
            url = artifact.url_of(f)
            assert artifact.archive or (url and url.startswith("https://")), (artifact.id, f.name)


def test_huggingface_downloads_name_a_commit() -> None:
    """A branch or tag can move under the pin, which is the whole thing prevented."""
    for artifact in _registry().values():
        for f in artifact.files:
            url = artifact.url_of(f) or ""
            match = re.match(r"https://huggingface\.co/[^/]+/[^/]+/resolve/([^/]+)/", url)
            if match:
                assert re.fullmatch(r"[0-9a-f]{40}", match.group(1)), (artifact.id, url)


def test_whisper_stamps_are_the_commits_they_download() -> None:
    for artifact in _registry().values():
        if artifact.snap == "whisper":
            assert artifact.stamp
            assert f"/resolve/{artifact.stamp}/" in (artifact.base_url or ""), artifact.id


def test_parakeet_int8_stamp_names_the_release_it_downloads() -> None:
    artifact = _registry()["model-parakeet-int8"]
    assert artifact.archive
    assert artifact.stamp == f"murmure-model {artifact.archive.url.split('/')[-2]}"


def test_parakeet_export_pins_agree() -> None:
    """The float components' stamp names the checkpoint and recipe the export
    tool writes, and the tool verifies the checkpoint's bytes."""
    tool = _text("dev/parakeet/export_parakeet_onnx.py")
    repo = re.search(r'^REPO = "([^"]+)"$', tool, re.M)
    revision = re.search(r'^REVISION = "([0-9a-f]{40})"$', tool, re.M)
    sha256 = re.search(r'^SHA256 = "([0-9a-f]{64})"$', tool, re.M)
    recipe = re.search(r"^RECIPE = ([0-9]+)$", tool, re.M)
    assert repo
    assert revision
    assert sha256
    assert recipe
    artifact = _registry()["model-parakeet-fp32"]
    assert artifact.stamp == f"{repo.group(1)}@{revision.group(1)} recipe {recipe.group(1)}"
    assert artifact.inputs["sha256"] == sha256.group(1)
    assert revision.group(1) in artifact.inputs["checkpoint"]


def _nemotron_checkpoints() -> dict[str, tuple[str, str, str]]:
    return {
        key: (repo, revision, sha256)
        for key, repo, revision, sha256 in re.findall(
            r'"([\w.]+)": Checkpoint\(\s*repo="([^"]+)",\s*revision="([^"]+)",'
            r'\s*file="[^"]+",\s*sha256="([^"]+)"',
            _text("dev/nemotron/export_nemotron_onnx.py"),
        )
    }


def test_nemotron_export_verifies_every_checkpoint() -> None:
    checkpoints = _nemotron_checkpoints()
    assert checkpoints, "dev/nemotron/export_nemotron_onnx.py names no Checkpoint"
    for key, (_repo, revision, sha256) in checkpoints.items():
        assert re.fullmatch(r"[0-9a-f]{40}", revision), f"{key}: {revision} is not a commit"
        assert re.fullmatch(r"[0-9a-f]{64}", sha256), f"{key}: no sha256 for the checkpoint"


def test_nemotron_pins_agree() -> None:
    """Each component's stamp names the checkpoint, right context and recipe
    the export tool writes, or the staging script would re-export forever, or
    stage graphs made from another checkpoint."""
    tool = _text("dev/nemotron/export_nemotron_onnx.py")
    right = re.search(r"^RIGHT_CONTEXT = ([0-9]+)$", tool, re.M)
    recipe = re.search(r"^RECIPE = ([0-9]+)$", tool, re.M)
    assert right
    assert recipe
    assert re.search(
        rf"^right_context={right.group(1)}$", _text("nemotron-snap/dev/download-models.sh"), re.M
    )
    components = {"en": "model-nemotron-en", "3.5": "model-nemotron-3-5"}
    checkpoints = _nemotron_checkpoints()
    assert set(checkpoints) == set(components)
    registry = _registry()
    for key, (repo, revision, sha256) in checkpoints.items():
        artifact = registry[components[key]]
        assert artifact.stamp == f"{repo}@{revision} rc {right.group(1)} recipe {recipe.group(1)}"
        assert artifact.inputs["sha256"] == sha256
        assert revision in artifact.inputs["checkpoint"]


def test_indicconformer_export_verifies_every_checkpoint() -> None:
    tool = _text("dev/indicconformer/export_indicconformer_onnx.py")
    shas = re.findall(r'sha256="([^"]*)"', tool)
    assert shas, "dev/indicconformer/export_indicconformer_onnx.py names no Checkpoint"
    for sha256 in shas:
        assert re.fullmatch(r"[0-9a-f]{64}", sha256), "no sha256 for a checkpoint"


def test_indicconformer_pins_agree() -> None:
    """The component's stamp names the checkpoint and recipe the export tool
    writes, or the staging script would re-export forever, or stage graphs
    made from another checkpoint."""
    tool = _text("dev/indicconformer/export_indicconformer_onnx.py")
    base = re.search(r'^BASE = "([^"]+)"$', tool, re.M)
    recipe = re.search(r"^RECIPE = ([0-9]+)$", tool, re.M)
    large = re.search(r'"large": Checkpoint\(\s*url=f?"([^"]+)",\s*sha256="([^"]+)"', tool)
    assert base
    assert recipe
    assert large
    url, sha256 = large.group(1).replace("{BASE}", base.group(1)), large.group(2)
    artifact = _registry()["model-indicconformer-hi"]
    assert artifact.inputs["checkpoint"] == url
    assert artifact.inputs["sha256"] == sha256
    assert artifact.stamp == f"{url} sha256:{sha256} hi recipe {recipe.group(1)}"
    assert re.search(r"^model=large$", _text("indicconformer-snap/dev/download-models.sh"), re.M)
