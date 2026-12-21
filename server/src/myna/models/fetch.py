"""Download, verify and install registry artifacts.

Every byte is hashed against its pin before it is exposed: a download lands in
the content-addressed cache only when it matches, and an install is built in a
hidden directory beside its destination and renamed into place only when every
file matches. A mismatch deletes what was fetched and raises.
"""

from __future__ import annotations

import hashlib
import os
import shutil
import sys
import tempfile
import time
import urllib.request
import zipfile
from collections.abc import Callable, Mapping
from pathlib import Path

from myna.models.registry import Artifact, File

STAMP_FILE = "UPSTREAM_REVISION"
BLOCK = 1 << 20
ATTEMPTS = 3
RETRY_DELAY = 5.0


class FetchError(Exception):
    """An artifact could not be fetched or did not match its pin."""


def sha256_of(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as f:
        while block := f.read(BLOCK):
            digest.update(block)
    return digest.hexdigest()


def default_cache() -> Path:
    base = os.environ.get("XDG_CACHE_HOME") or Path.home() / ".cache"
    return Path(base) / "myna" / "models" / "blobs"


def default_dest(prefix: Path | None = None) -> Path:
    if prefix is not None:
        return prefix / "share" / "myna" / "models"
    base = os.environ.get("XDG_DATA_HOME") or Path.home() / ".local" / "share"
    return Path(base) / "myna" / "models"


def eprint(message: str) -> None:
    """Progress on a terminal; silent when stderr is a log."""
    if sys.stderr.isatty():
        print(f"\r{message}", end="", file=sys.stderr, flush=True)


def _download(url: str, sha256: str, blob: Path, progress: Callable[[str], None]) -> None:
    blob.parent.mkdir(parents=True, exist_ok=True)
    part = blob.with_name(f"{blob.name}.part")
    have = part.stat().st_size if part.exists() else 0
    request = urllib.request.Request(url, headers={"Range": f"bytes={have}-"} if have else {})  # noqa: S310 - registry urls are https; tests use a local server
    try:
        with urllib.request.urlopen(request, timeout=60) as response:  # noqa: S310 - see above
            resumed = have and response.status == 206
            with part.open("ab" if resumed else "wb") as out:
                while block := response.read(BLOCK):
                    out.write(block)
                    progress(f"{url.rsplit('/', 1)[-1]}: {out.tell() / 1e6:.0f} MB")
    except OSError as error:
        raise FetchError(f"{url}: {error}") from error
    found = sha256_of(part)
    if found != sha256:
        part.unlink()
        raise FetchError(f"{url}: sha256 is {found}, the registry pins {sha256}")
    part.replace(blob)


def ensure_blob(
    url: str | None,
    sha256: str,
    cache: Path,
    progress: Callable[[str], None] = lambda _: None,
) -> Path:
    """The cached file with this sha256, downloading it when absent or corrupt."""
    blob = cache / sha256
    if blob.is_file() and sha256_of(blob) == sha256:
        return blob
    blob.unlink(missing_ok=True)
    if url is None:
        raise FetchError(f"{sha256} is not cached and has no url")
    # A mirror now and then sends a short or wrong body; the pin catches it.
    for attempt in range(1, ATTEMPTS):
        try:
            _download(url, sha256, blob, progress)
        except FetchError as error:
            progress(f"{error}; trying again")
            time.sleep(RETRY_DELAY * attempt)
        else:
            return blob
    _download(url, sha256, blob, progress)
    return blob


def _expose(blob: Path, target: Path, sha256: str, link: bool) -> None:
    """Put the verified blob at target: hardlinked, or copied while hashing."""
    if link:
        if sha256_of(blob) != sha256:
            raise FetchError(f"{blob} no longer matches its pin")
        try:
            os.link(blob, target)
        except OSError:
            shutil.copy2(blob, target)
        return
    digest = hashlib.sha256()
    with blob.open("rb") as src, target.open("wb") as out:
        while block := src.read(BLOCK):
            digest.update(block)
            out.write(block)
    if digest.hexdigest() != sha256:
        raise FetchError(f"{blob} no longer matches its pin")


def _unpack(artifact: Artifact, cache: Path, progress: Callable[[str], None]) -> None:
    """Cache each member the archive carries, verified, unless already cached."""
    archive = artifact.archive
    if archive is None:
        return
    if all((cache / f.sha256).is_file() for f in artifact.files):
        return
    zipped = ensure_blob(archive.url, archive.sha256, cache, progress)
    with zipfile.ZipFile(zipped) as zf:
        for f in artifact.files:
            part = cache / f"{f.sha256}.part"
            try:
                with zf.open(f"{archive.root}/{f.name}") as src, part.open("wb") as out:
                    shutil.copyfileobj(src, out, BLOCK)
            except KeyError as error:
                raise FetchError(f"{artifact.id}: the archive has no {f.name}") from error
            if sha256_of(part) != f.sha256:
                part.unlink()
                raise FetchError(f"{artifact.id}: {f.name} in the archive is not the pinned file")
            part.replace(cache / f.sha256)


def installed(artifact: Artifact, directory: Path) -> bool:
    """Whether directory holds every file of artifact, byte for byte."""
    try:
        for f in artifact.files:
            path = directory / f.name
            if not path.is_file() or sha256_of(path) != f.sha256:
                return False
        if artifact.stamp:
            return (directory / STAMP_FILE).read_text(encoding="utf-8") == artifact.stamp + "\n"
        return True
    except OSError:
        return False


def _place(
    artifact: Artifact,
    f: File,
    building: Path,
    cache: Path,
    source: Path | None,
    link: bool,
    progress: Callable[[str], None],
) -> None:
    if source is not None:
        blob = source / f.name
        if not blob.is_file() or sha256_of(blob) != f.sha256:
            raise FetchError(f"{artifact.id}: {blob} is missing or not the pinned {f.sha256}")
    else:
        blob = ensure_blob(artifact.url_of(f), f.sha256, cache, progress)
    _expose(blob, building / f.name, f.sha256, link)


def install(
    artifact: Artifact,
    dest: Path,
    cache: Path,
    *,
    link: bool = False,
    source: Path | None = None,
    name: str | None = None,
    progress: Callable[[str], None] = lambda _: None,
) -> Path:
    """Install artifact as dest/<id>, exposed only once every file verified.

    source is a directory holding the files of an artifact with no url; name
    replaces the id as the directory's name.
    """
    if artifact.kind == "export":
        raise FetchError(f"{artifact.id} is built from {artifact.inputs}, not downloaded")
    final = dest / (name or artifact.id)
    if installed(artifact, final):
        return final
    dest.mkdir(parents=True, exist_ok=True)
    building = Path(tempfile.mkdtemp(dir=dest, prefix=f".{final.name}."))
    try:
        if artifact.archive:
            _unpack(artifact, cache, progress)
        for f in artifact.files:
            _place(artifact, f, building, cache, source, link, progress)
        if artifact.stamp:
            (building / STAMP_FILE).write_text(artifact.stamp + "\n", encoding="utf-8")
        for path in building.iterdir():
            path.chmod(0o644)
        building.chmod(0o755)
        retired = None
        if final.exists():
            retired = dest / f".{final.name}.old-{os.getpid()}"
            final.rename(retired)
        building.rename(final)
        if retired:
            shutil.rmtree(retired)
    except BaseException:
        shutil.rmtree(building, ignore_errors=True)
        raise
    return final


def adopt(artifacts: Mapping[str, Artifact], directory: Path, cache: Path) -> int:
    """Hardlink the files under directory that the registry pins into cache."""
    pins = {f.sha256 for a in artifacts.values() for f in a.files}
    pins |= {a.archive.sha256 for a in artifacts.values() if a.archive}
    cache.mkdir(parents=True, exist_ok=True)
    adopted = 0
    for path in sorted(p for p in directory.rglob("*") if p.is_file() and not p.is_symlink()):
        digest = sha256_of(path)
        blob = cache / digest
        if digest in pins and not blob.exists():
            try:
                os.link(path, blob)
            except OSError:
                shutil.copy2(path, blob)
            adopted += 1
    return adopted
