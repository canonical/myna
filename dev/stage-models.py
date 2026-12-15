#!/usr/bin/env python3
"""Stage a text snap's model components into <snap-dir>/components/.

    dev/stage-models.py <snap-dir> [--from <component>=<dir>]...

Each <snap-dir>/models/<component>/ is one component: its
myna-text-model.json lists the files the component ships, each pinned by
sha256. A file with a url is fetched once into the cache
(~/.cache/myna/models/<snap>/<sha256>/<name>); one without is copied from the
directory --from names for its component. Either must match its pin. The
component then holds those files, everything else in models/<component>/
(the manifest, NOTICE, a config) and the text of its licence from
/usr/share/common-licenses. A component no longer under models/ is removed.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import shutil
import sys
import urllib.request
from pathlib import Path

MANIFEST = "myna-text-model.json"
CACHE = Path(os.environ.get("XDG_CACHE_HOME", Path.home() / ".cache")) / "myna" / "models"


def sha256(path: Path) -> str | None:
    if not path.is_file():
        return None
    digest = hashlib.sha256()
    with path.open("rb") as f:
        for block in iter(lambda: f.read(1 << 20), b""):
            digest.update(block)
    return digest.hexdigest()


def fetch(cache: Path, name: str, pin: str, url: str) -> Path:
    cached = cache / pin / name
    if sha256(cached) != pin:
        cached.parent.mkdir(parents=True, exist_ok=True)
        part = cached.with_name(name + ".part")
        with urllib.request.urlopen(url, timeout=60) as response, part.open("wb") as out:  # noqa: S310 - trusted HTTPS model/store endpoint
            shutil.copyfileobj(response, out)
        part.replace(cached)
    return cached


def link(source: Path, target: Path) -> None:
    target.unlink(missing_ok=True)
    try:
        os.link(source, target)
    except OSError:
        shutil.copy2(source, target)


def snap_name(snap_dir: Path) -> str:
    for line in (snap_dir / "snap" / "snapcraft.yaml").read_text(encoding="utf-8").splitlines():
        if line.startswith("name:"):
            return line.split(":", 1)[1].strip()
    sys.exit(f"{snap_dir}: snapcraft.yaml names no snap")


def stage(snap_dir: Path, component: Path, sources: dict[str, Path]) -> None:
    manifest = json.loads((component / MANIFEST).read_text(encoding="utf-8"))
    out = snap_dir / "components" / component.name
    out.mkdir(parents=True, exist_ok=True)
    shipped = set()
    for spec in manifest.get("files", []):
        name, pin = spec["name"], spec["sha256"]
        if "url" in spec:
            source = fetch(CACHE / snap_name(snap_dir), name, pin, spec["url"])
        elif component.name in sources:
            source = sources[component.name] / name
        else:
            sys.exit(f"{component.name}: {name} has no url; pass --from {component.name}=<dir>")
        found = sha256(source)
        if found != pin:
            why = "missing" if found is None else f"not the pinned {pin}"
            sys.exit(f"{component.name}: {source}: {why}")
        if sha256(out / name) != pin:
            link(source, out / name)
        shipped.add(name)
    for extra in component.iterdir():
        shutil.copy2(extra, out / extra.name)
        shipped.add(extra.name)
    shutil.copy2(Path("/usr/share/common-licenses") / manifest["license"], out / "LICENSE")
    shipped.add("LICENSE")
    for staged in out.iterdir():
        if staged.name not in shipped:
            staged.unlink()
        else:
            staged.chmod(0o644)
    print(f"{component.name}: staged {len(shipped)} files")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("snap_dir", type=Path)
    parser.add_argument("--from", dest="sources", action="append", default=[])
    args = parser.parse_args()
    sources = {}
    for given in args.sources:
        component, _, directory = given.partition("=")
        sources[component] = Path(directory).expanduser()
    models = sorted(p for p in (args.snap_dir / "models").iterdir() if p.is_dir())
    for component in models:
        stage(args.snap_dir, component, sources)
    names = {m.name for m in models}
    components = args.snap_dir / "components"
    for old in components.iterdir() if components.is_dir() else []:
        if old.name not in names:
            shutil.rmtree(old)
            print(f"{old.name}: removed")


if __name__ == "__main__":
    main()
