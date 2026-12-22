#!/usr/bin/env python3
"""Drop a snap's model components that a build not published does not need.

    dev/trim-components.py SNAP-DIR KEEP...

A snap packs every model component, gigabytes of them: packing took four
minutes of whisper's build. A run that releases nothing needs only the
component its smoke test transcribes with and those the e2e jobs sideload
(e2e-tests/ci-components.sh), so this edits snap/snapcraft.yaml in the CI
checkout: it drops the other model-* components, their `organize` lines and
their staged directories. Likewise the hardware components (NVIDIA's CUDA
libraries, the AMD NPU runtime) and the parts that only build them: a build
that releases nothing runs on the CPU. Never run it where the snap is published.
"""

from __future__ import annotations

import itertools
import re
import shutil
import sys
from pathlib import Path


def drop_parts(lines: list[str], drop: set[str]) -> list[str]:
    """Without the parts whose every `(component/X)` is dropped (they only build it)."""
    parts = next(i for i, line in enumerate(lines) if line.startswith("parts:"))
    end = next((i for i in range(parts + 1, len(lines)) if re.match(r"\S", lines[i])), len(lines))
    starts = [i for i in range(parts + 1, end) if re.match(r"  [\w.-]+:\s*$", lines[i])]
    removed: list[str] = []
    out = lines[: parts + 1]
    bounds = [*starts, end]
    out += lines[parts + 1 : bounds[0]]
    for first, last in itertools.pairwise(bounds):
        block = lines[first:last]
        refs = {m for line in block for m in re.findall(r"\(component/([\w.-]+)\)", line)}
        if refs and refs <= drop:
            removed.append(lines[first].strip().rstrip(":"))
        else:
            out += block
    out += lines[end:]
    for name in removed:
        if any(re.search(rf"after:.*\b{re.escape(name)}\b", line) for line in out):
            sys.exit(f"trim-components: a part comes after {name}, which only builds a component")
    return out


def main(argv: list[str]) -> int:
    snap_dir, keep = Path(argv[1]), set(argv[2:])
    recipe = snap_dir / "snap" / "snapcraft.yaml"
    lines = recipe.read_text().splitlines(keepends=True)

    def component_block(text: list[str]) -> tuple[int, int]:
        first = next(i for i, line in enumerate(text) if line.startswith("components:"))
        last = next((i for i in range(first + 1, len(text)) if re.match(r"\S", text[i])), len(text))
        return first, last

    start, end = component_block(lines)
    names = [
        m.group(1) for line in lines[start + 1 : end] if (m := re.match(r"  ([\w.-]+):", line))
    ]
    missing = keep - set(names)
    if missing:
        sys.exit(f"trim-components: {recipe} has no component {sorted(missing)}")
    drop = [n for n in names if n not in keep]
    lines = drop_parts(lines, set(drop))
    start, end = component_block(lines)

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
