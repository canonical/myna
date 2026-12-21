"""The model artifact registry: what Myna ships, where from, and its sha256.

One entry per installable artifact (a snap component, a directory under
``$XDG_DATA_HOME/myna/models``). Packagings read it and never restate a URL
or a checksum. Standard library only.
"""

from __future__ import annotations

import json
import re
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

DATA = Path(__file__).parent / "data"
SCHEMA = 1
FAMILIES = ("speech", "text", "translation", "voice", "diarization")
KINDS = ("download", "export", "local")
SHA256 = re.compile(r"[0-9a-f]{64}")
ID = re.compile(r"[a-z0-9][a-z0-9.-]*")


class RegistryError(Exception):
    """The registry is malformed."""


@dataclass(frozen=True)
class File:
    name: str
    sha256: str
    size: int | None = None
    url: str | None = None


@dataclass(frozen=True)
class Archive:
    """A zip the files are extracted from, pinned as a whole."""

    url: str
    sha256: str
    root: str
    size: int | None = None


@dataclass(frozen=True)
class Artifact:
    id: str
    family: str
    model: str
    kind: str
    license: str
    attribution: str
    source: str
    snap: str | None = None
    arch: tuple[str, ...] = ()
    stamp: str | None = None
    base_url: str | None = None
    archive: Archive | None = None
    files: tuple[File, ...] = ()
    inputs: dict[str, str] = field(default_factory=dict)
    requires: dict[str, object] = field(default_factory=dict)

    @property
    def size(self) -> int | None:
        sizes = [f.size for f in self.files if f.size is not None]
        return sum(sizes) if sizes and len(sizes) == len(self.files) else None

    def url_of(self, file: File) -> str | None:
        if file.url:
            return file.url
        if not self.base_url or self.archive:
            return None
        if "{name}" in self.base_url:
            return self.base_url.replace("{name}", file.name)
        return self.base_url + file.name


def _file(raw: dict[str, Any]) -> File:
    return File(raw["name"], raw["sha256"], raw.get("size"), raw.get("url"))


def _artifact(raw: dict[str, Any]) -> Artifact:
    archive = raw.get("archive")
    return Artifact(
        id=raw["id"],
        family=raw["family"],
        model=raw["model"],
        kind=raw["kind"],
        license=raw["license"],
        attribution=raw["attribution"],
        source=raw["source"],
        snap=raw.get("snap"),
        arch=tuple(raw.get("arch", ())),
        stamp=raw.get("stamp"),
        base_url=raw.get("base_url"),
        archive=Archive(**archive) if archive else None,
        files=tuple(_file(f) for f in raw.get("files", ())),
        inputs=raw.get("inputs", {}),
        requires=raw.get("requires", {}),
    )


def validate(raw: dict[str, Any]) -> None:
    where = raw.get("id", "?")
    for key in ("id", "family", "model", "kind", "license", "attribution", "source"):
        if not raw.get(key):
            raise RegistryError(f"{where}: {key} is missing")
    if not ID.fullmatch(raw["id"]):
        raise RegistryError(f"{where}: bad id")
    if raw["family"] not in FAMILIES:
        raise RegistryError(f"{where}: family {raw['family']!r} is not one of {FAMILIES}")
    if raw["kind"] not in KINDS:
        raise RegistryError(f"{where}: kind {raw['kind']!r} is not one of {KINDS}")
    files = raw.get("files", [])
    if raw["kind"] == "export":
        if files or not raw.get("inputs"):
            raise RegistryError(f"{where}: an export pins its inputs and ships no files")
        return
    if not files:
        raise RegistryError(f"{where}: no files")
    names = [f["name"] for f in files]
    if len(set(names)) != len(names):
        raise RegistryError(f"{where}: duplicate file names")
    for f in files:
        if "/" in f["name"] or f["name"] in (".", ".."):
            raise RegistryError(f"{where}: {f['name']!r} is not a plain file name")
        if not SHA256.fullmatch(f.get("sha256", "")):
            raise RegistryError(f"{where}: {f['name']} has no sha256")
    archive = raw.get("archive")
    if archive and not SHA256.fullmatch(archive.get("sha256", "")):
        raise RegistryError(f"{where}: the archive has no sha256")
    urls = [archive["url"]] if archive else [f.get("url") or raw.get("base_url") for f in files]
    if raw["kind"] == "download":
        for url in urls:
            if not url or not url.startswith("https://"):
                raise RegistryError(f"{where}: a download needs an https url, got {url!r}")
    elif any(urls):
        raise RegistryError(f"{where}: a local artifact has no url")


def load(directory: Path = DATA) -> dict[str, Artifact]:
    artifacts: dict[str, Artifact] = {}
    for path in sorted(directory.glob("*.json")):
        document = json.loads(path.read_text(encoding="utf-8"))
        if document.get("schema") != SCHEMA:
            raise RegistryError(f"{path.name}: schema is not {SCHEMA}")
        for raw in document["artifacts"]:
            validate(raw)
            if raw["id"] in artifacts:
                raise RegistryError(f"{raw['id']}: declared twice")
            artifacts[raw["id"]] = _artifact(raw)
    return artifacts


def select(
    artifacts: dict[str, Artifact],
    *,
    snap: str | None = None,
    family: str | None = None,
    arch: str | None = None,
) -> list[Artifact]:
    return [
        a
        for a in artifacts.values()
        if (snap is None or a.snap == snap)
        and (family is None or a.family == family)
        and (arch is None or not a.arch or arch in a.arch)
    ]
