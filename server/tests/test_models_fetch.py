"""myna-models: a download is verified before anything is exposed."""

from __future__ import annotations

import hashlib
import io
import threading
import zipfile
from collections.abc import Iterator
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Any, ClassVar

import pytest

from myna.models import cli, fetch
from myna.models.registry import Archive, Artifact, File, RegistryError, load, validate


def sha(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


class Quiet(SimpleHTTPRequestHandler):
    hits: ClassVar[list[str]] = []

    def log_message(self, *_args: object) -> None:
        Quiet.hits.append(self.path)


@pytest.fixture
def server(tmp_path: Path) -> Iterator[tuple[str, Path]]:
    root = tmp_path / "www"
    root.mkdir()
    Quiet.hits = []
    httpd = ThreadingHTTPServer(("127.0.0.1", 0), partial(Quiet, directory=str(root)))
    threading.Thread(target=httpd.serve_forever, daemon=True).start()
    yield f"http://127.0.0.1:{httpd.server_port}/", root
    httpd.shutdown()


@pytest.fixture(autouse=True)
def no_retry_delay(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr(fetch, "RETRY_DELAY", 0)


def artifact(base: str, files: dict[str, bytes], **extra: Any) -> Artifact:
    return Artifact(
        id="model-x",
        family="speech",
        model="x/1",
        kind="download",
        license="MIT",
        attribution="t",
        source="t",
        base_url=base,
        files=tuple(File(n, sha(d), len(d)) for n, d in files.items()),
        **extra,
    )


def test_install_exposes_the_pinned_files_and_nothing_else(server, tmp_path: Path) -> None:
    base, www = server
    files = {"a.bin": b"alpha" * 1000, "b.txt": b"beta"}
    for name, data in files.items():
        (www / name).write_bytes(data)
    dest, cache = tmp_path / "data", tmp_path / "cache"
    path = fetch.install(artifact(base, files, stamp="rev 1"), dest, cache)
    assert path == dest / "model-x"
    assert sorted(p.name for p in path.iterdir()) == ["UPSTREAM_REVISION", "a.bin", "b.txt"]
    assert (path / "a.bin").read_bytes() == files["a.bin"]
    assert [p.name for p in dest.iterdir()] == ["model-x"]


def test_a_second_install_makes_no_request(server, tmp_path: Path) -> None:
    base, www = server
    (www / "a.bin").write_bytes(b"data")
    art = artifact(base, {"a.bin": b"data"})
    fetch.install(art, tmp_path / "d", tmp_path / "c")
    seen = len(Quiet.hits)
    fetch.install(art, tmp_path / "d", tmp_path / "c")
    assert len(Quiet.hits) == seen


def test_a_tampered_download_is_refused_and_nothing_is_exposed(server, tmp_path: Path) -> None:
    base, www = server
    (www / "a.bin").write_bytes(b"what the server really sends")
    art = artifact(base, {"a.bin": b"what the registry pins"})
    dest, cache = tmp_path / "data", tmp_path / "cache"
    with pytest.raises(fetch.FetchError, match="sha256 is"):
        fetch.install(art, dest, cache)
    assert list(dest.iterdir()) == []
    assert list(cache.iterdir()) == []
    assert len(Quiet.hits) == fetch.ATTEMPTS


def test_a_bad_response_is_tried_again(server, tmp_path: Path, monkeypatch) -> None:
    base, www = server
    (www / "a.bin").write_bytes(b"a mirror's bad day")
    download = fetch._download

    def then_heal(*args: Any) -> None:
        try:
            download(*args)
        finally:
            (www / "a.bin").write_bytes(b"pinned")

    monkeypatch.setattr(fetch, "_download", then_heal)
    path = fetch.install(artifact(base, {"a.bin": b"pinned"}), tmp_path / "d", tmp_path / "c")
    assert (path / "a.bin").read_bytes() == b"pinned"
    assert len(Quiet.hits) == 2


def test_one_bad_file_exposes_none_of_the_artifact(server, tmp_path: Path) -> None:
    base, www = server
    (www / "good").write_bytes(b"good")
    (www / "bad").write_bytes(b"tampered")
    art = artifact(base, {"good": b"good", "bad": b"pinned"})
    with pytest.raises(fetch.FetchError):
        fetch.install(art, tmp_path / "data", tmp_path / "cache")
    assert list((tmp_path / "data").iterdir()) == []


def test_a_corrupted_install_is_replaced_not_trusted(server, tmp_path: Path) -> None:
    base, www = server
    (www / "a.bin").write_bytes(b"data")
    art = artifact(base, {"a.bin": b"data"})
    path = fetch.install(art, tmp_path / "d", tmp_path / "c")
    (path / "a.bin").write_bytes(b"flipped")
    assert not fetch.installed(art, path)
    fetch.install(art, tmp_path / "d", tmp_path / "c")
    assert (path / "a.bin").read_bytes() == b"data"


def test_a_corrupted_cache_blob_is_downloaded_again(server, tmp_path: Path) -> None:
    base, www = server
    (www / "a.bin").write_bytes(b"data")
    art = artifact(base, {"a.bin": b"data"})
    cache = tmp_path / "c"
    fetch.install(art, tmp_path / "d1", cache)
    (cache / sha(b"data")).write_bytes(b"rotted")
    fetch.install(art, tmp_path / "d2", cache)
    assert (tmp_path / "d2" / "model-x" / "a.bin").read_bytes() == b"data"


def test_a_partial_download_resumes(server, tmp_path: Path) -> None:
    base, www = server
    data = b"0123456789" * 100
    (www / "a.bin").write_bytes(data)
    cache = tmp_path / "c"
    cache.mkdir()
    (cache / f"{sha(data)}.part").write_bytes(data[:300])
    fetch.install(artifact(base, {"a.bin": data}), tmp_path / "d", cache)
    assert (tmp_path / "d" / "model-x" / "a.bin").read_bytes() == data


def test_link_installs_share_the_cached_bytes(server, tmp_path: Path) -> None:
    base, www = server
    (www / "a.bin").write_bytes(b"data")
    cache = tmp_path / "c"
    path = fetch.install(artifact(base, {"a.bin": b"data"}), tmp_path / "d", cache, link=True)
    assert (path / "a.bin").stat().st_ino == (cache / sha(b"data")).stat().st_ino


def test_an_archive_is_pinned_whole_and_its_members_each(server, tmp_path: Path) -> None:
    base, www = server
    buffer = io.BytesIO()
    with zipfile.ZipFile(buffer, "w") as zf:
        zf.writestr("bundle/a.onnx", b"graph")
        zf.writestr("bundle/extra.txt", b"not pinned")
    raw = buffer.getvalue()
    (www / "bundle.zip").write_bytes(raw)
    art = Artifact(
        id="model-z", family="speech", model="z", kind="download", license="MIT",
        attribution="t", source="t", archive=Archive(base + "bundle.zip", sha(raw), "bundle"),
        files=(File("a.onnx", sha(b"graph")),),
    )  # fmt: skip
    path = fetch.install(art, tmp_path / "d", tmp_path / "c")
    assert [p.name for p in path.iterdir()] == ["a.onnx"]
    wrong = Artifact(**{**art.__dict__, "files": (File("a.onnx", sha(b"other")),)})
    with pytest.raises(fetch.FetchError):
        fetch.install(wrong, tmp_path / "d2", tmp_path / "c")
    assert list((tmp_path / "d2").iterdir()) == []


def test_a_local_artifact_installs_only_from_files_that_match(tmp_path: Path) -> None:
    src = tmp_path / "src"
    src.mkdir()
    (src / "t.onnx").write_bytes(b"tagger")
    art = Artifact(
        id="model-t", family="text", model="t", kind="local", license="MIT",
        attribution="t", source="t", files=(File("t.onnx", sha(b"tagger")),),
    )  # fmt: skip
    with pytest.raises(fetch.FetchError, match="no url"):
        fetch.install(art, tmp_path / "d", tmp_path / "c")
    (src / "t.onnx").write_bytes(b"swapped")
    with pytest.raises(fetch.FetchError, match="not the pinned"):
        fetch.install(art, tmp_path / "d", tmp_path / "c", source=src)
    (src / "t.onnx").write_bytes(b"tagger")
    assert fetch.install(art, tmp_path / "d", tmp_path / "c", source=src).is_dir()


def test_an_export_is_not_downloadable(tmp_path: Path) -> None:
    export = load()["model-nemotron-en"]
    with pytest.raises(fetch.FetchError, match="not downloaded"):
        fetch.install(export, tmp_path / "d", tmp_path / "c")


def test_adopt_hardlinks_only_what_the_registry_pins(tmp_path: Path) -> None:
    data = b"pinned"
    art = artifact("https://x/", {"a.bin": data})
    old = tmp_path / "old"
    old.mkdir()
    (old / "renamed.bin").write_bytes(data)
    (old / "other.bin").write_bytes(b"unrelated")
    assert fetch.adopt({art.id: art}, old, tmp_path / "c") == 1
    assert [p.name for p in (tmp_path / "c").iterdir()] == [sha(data)]


def test_the_cli_refuses_a_tampered_pin_with_status_1(
    server, tmp_path: Path, monkeypatch, capsys
) -> None:
    base, www = server
    (www / "a.bin").write_bytes(b"served")
    art = artifact(base, {"a.bin": b"pinned"})
    monkeypatch.setattr(cli, "load", lambda: {art.id: art})
    status = cli.main(
        ["install", art.id, "--dest", str(tmp_path / "d"), "--cache", str(tmp_path / "c")]
    )
    assert status == 1
    assert "registry pins" in capsys.readouterr().err
    assert list((tmp_path / "d").iterdir()) == []


def test_the_default_destination_follows_xdg_and_prefix(monkeypatch, tmp_path: Path) -> None:
    monkeypatch.setenv("XDG_DATA_HOME", str(tmp_path / "xdg"))
    assert fetch.default_dest() == tmp_path / "xdg" / "myna" / "models"
    assert fetch.default_dest(tmp_path / "usr") == tmp_path / "usr" / "share" / "myna" / "models"


# The registry itself.


def raw(**changes: object) -> dict:
    base: dict = {
        "id": "model-a", "family": "speech", "model": "a", "kind": "download",
        "license": "MIT", "attribution": "t", "source": "t",
        "base_url": "https://example.org/", "files": [{"name": "f", "sha256": "0" * 64}],
    }  # fmt: skip
    return {**base, **changes}


def test_the_shipped_registry_is_valid_and_complete() -> None:
    artifacts = load()
    assert {a.family for a in artifacts.values()} == {
        "speech", "text", "translation", "voice", "diarization",
    }  # fmt: skip
    for a in artifacts.values():
        assert a.license
        assert a.attribution
        if a.kind == "download":
            assert a.size, f"{a.id} has no disk size"


@pytest.mark.parametrize(
    "bad",
    [
        {"files": [{"name": "f", "sha256": "abc"}]},
        {"base_url": "http://example.org/"},
        {"family": "music"},
        {"files": [{"name": "../f", "sha256": "0" * 64}]},
        {"files": [{"name": "f", "sha256": "0" * 64}] * 2},
        {"kind": "export"},
        {"license": ""},
    ],
)
def test_a_malformed_entry_is_rejected(bad: dict) -> None:
    with pytest.raises(RegistryError):
        validate(raw(**bad))


def test_the_daemon_and_providers_import_no_network_client() -> None:
    """myna-models is the only Myna Python code that opens a connection."""
    root = Path(__file__).resolve().parents[1] / "src" / "myna"
    offenders = [
        p.relative_to(root).as_posix()
        for part in ("core", "server")
        for p in (root / part).rglob("*.py")
        if any(
            f"import {m}" in p.read_text(encoding="utf-8")
            or f"from {m}" in p.read_text(encoding="utf-8")
            for m in ("urllib.request", "http.client", "requests", "httpx", "aiohttp")
        )
    ]
    assert offenders == []


def test_the_cli_lists_selects_and_stamps(capsys) -> None:
    assert cli.main(["list", "--snap", "whisper", "--arch", "arm64", "--ids"]) == 0
    assert capsys.readouterr().out.split() == [
        "model-tiny-ct2",
        "model-base-ct2",
        "model-small-ct2",
    ]
    assert cli.main(["list", "--family", "diarization", "--json"]) == 0
    assert '"model-nemotron-3-diarization-int8"' in capsys.readouterr().out
    assert cli.main(["stamp", "model-parakeet-int8"]) == 0
    assert capsys.readouterr().out.strip() == "murmure-model 1.2.0"
    with pytest.raises(SystemExit, match="unknown artifact"):
        cli.main(["stamp", "model-nope"])


def test_the_cli_installs_verifies_and_adopts(server, tmp_path: Path, monkeypatch, capsys) -> None:
    base, www = server
    (www / "a.bin").write_bytes(b"data")
    art = artifact(base, {"a.bin": b"data"})
    monkeypatch.setattr(cli, "load", lambda: {art.id: art})
    dest, cache = tmp_path / "d", tmp_path / "c"
    assert cli.main(["install", art.id, "--dest", str(dest), "--cache", str(cache)]) == 0
    assert cli.main(["verify", "--dest", str(dest)]) == 0
    assert capsys.readouterr().out.endswith("model-x: ok\n")
    (dest / art.id / "a.bin").write_bytes(b"flipped")
    assert cli.main(["verify", art.id, "--dest", str(dest)]) == 1
    assert cli.main(["verify", "--prefix", str(tmp_path / "none")]) == 0
    assert cli.main(["adopt", str(dest), "--cache", str(tmp_path / "c2")]) == 0
    assert "adopted 0 files" in capsys.readouterr().out
