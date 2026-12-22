#!/usr/bin/env python3
"""Drop a snap's model components that a build not published does not need.

    dev/trim-components.py SNAP-DIR KEEP...

A snap packs every model component, gigabytes of them: packing took four
minutes of whisper's build. A run that releases nothing needs only the
component its smoke test transcribes with and those the e2e jobs sideload
(e2e-tests/ci-components.sh), so this edits snap/snapcraft.yaml in the CI
checkout: it drops the other model-* components, their `organize` lines and
their staged directories. Never run it where the snap is published.
"""

from __future__ import annotations

import re
import shutil
import sys
from pathlib import Path


def main(argv: list[str]) -> int:
    snap_dir, keep = Path(argv[1]), set(argv[2:])
    recipe = snap_dir / "snap" / "snapcraft.yaml"
    lines = recipe.read_text().splitlines(keepends=True)

    start = next(i for i, line in enumerate(lines) if line.startswith("components:"))
    end = next((i for i in range(start + 1, len(lines)) if re.match(r"\S", lines[i])), len(lines))
    names = [
        m.group(1)
        for line in lines[start + 1 : end]
        if (m := re.match(r"  (model-[\w.-]+):", line))
    ]
    missing = keep - set(names) - {n for n in keep if not n.startswith("model-")}
    if missing:
        sys.exit(f"trim-components: {recipe} has no component {sorted(missing)}")
    drop = [n for n in names if n not in keep]

    out = lines[:start]
    skipping = False
    for line in lines[start:end]:
        if m := re.match(r"  ([\w.-]+):", line):
            skipping = m.group(1) in drop
        if not skipping:
            out.append(line)
    out += lines[end:]

    rest = []
    for line in out:
        m = re.search(r"\(component/([\w.-]+)\)", line)
        if m and m.group(1) in drop:
            source = re.match(r'\s*"?([^"*]+)/\*', line)
            if source:
                shutil.rmtree(snap_dir / "components" / source.group(1), ignore_errors=True)
            continue
        rest.append(line)
    recipe.write_text("".join(rest))
    sys.stdout.write(f"trim-components: {snap_dir.name} keeps {sorted(keep)}, drops {drop}\n")
    return 0


sys.exit(main(sys.argv))
