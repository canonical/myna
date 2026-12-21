#!/usr/bin/env python3
"""Stage a text snap's model components into <snap-dir>/components/.

    dev/stage-models.py <snap-dir> [--from <component>=<dir>]...

Each <snap-dir>/models/<component>/ is one component, and a registry artifact
of the same id (server/src/myna/models/data/) pins its files by sha256. They
are installed through the fetcher (hardlinked from its cache, downloading what
is missing); an artifact with no url is copied from the directory --from names
for its component. The component then holds those files, everything else in
models/<component>/ (the manifest, NOTICE, a config) and the text of its
licence from /usr/share/common-licenses. A component no longer under models/
is removed.
"""

from __future__ import annotations

import argparse
import json
import shutil
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "server" / "src"))

from myna.models import fetch, registry

MANIFEST = "myna-text-model.json"


def stage(
    snap_dir: Path,
    component: Path,
    artifacts: dict[str, registry.Artifact],
    sources: dict[str, Path],
) -> None:
    if component.name not in artifacts:
        sys.exit(f"{component.name}: no artifact of that id in the model registry")
    artifact = artifacts[component.name]
    manifest = json.loads((component / MANIFEST).read_text(encoding="utf-8"))
    components = snap_dir / "components"
    try:
        out = fetch.install(
            artifact,
            components,
            fetch.default_cache(),
            link=True,
            source=sources.get(component.name),
            progress=fetch.eprint,
        )
    except fetch.FetchError as error:
        sys.exit(f"{component.name}: {error}")
    shipped = {f.name for f in artifact.files}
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
    artifacts = registry.load()
    models = sorted(p for p in (args.snap_dir / "models").iterdir() if p.is_dir())
    for component in models:
        stage(args.snap_dir, component, artifacts, sources)
    names = {m.name for m in models}
    components = args.snap_dir / "components"
    for old in components.iterdir() if components.is_dir() else []:
        if old.name not in names:
            shutil.rmtree(old)
            print(f"{old.name}: removed")


if __name__ == "__main__":
    main()
