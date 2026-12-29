#!/usr/bin/python3 -I
"""Every screenshot of a CI run on one page, the desktops side by side.

    gallery.py --shots DIR --out FILE.html [--title T] [--run ID] [--commit SHA]

DIR holds what `gh run download --pattern 'screenshots-*'` leaves:
screenshots-<set>-<shard>/<suite>/<checkpoint>.png, a set being a release
(GNOME) or <desktop>-<release>. The page is one file, its images WebP data
URIs, so GitHub can show it from the run without a download. gallery.html
is the viewer: it is driven from the keyboard, its keys listed at the bottom.
Beside each screenshot it says what the suite's code does (suite_notes.py).

Needs `cwebp` (package webp); run with `python3 -I`.
"""

import argparse
import base64
import json
import os
import re
import subprocess
import sys
from collections import defaultdict
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parent))
import suite_notes  # noqa: E402

SUITES = Path(__file__).parents[1] / "suites"
TEMPLATE = Path(__file__).with_name("gallery.html")
ARTIFACT = re.compile(r"screenshots-(?P<set>.+)-\d+")
# In the page's order; an artifact without a desktop in its name is GNOME's.
DESKTOPS = {"": "GNOME", "kde": "Plasma", "xubuntu": "Xfce"}


def column(name):
    """Where the set `xubuntu-noble` sorts, and what it is called."""
    desktop, _, release = name.rpartition("-")
    return (list(DESKTOPS).index(desktop), release), f"{DESKTOPS[desktop]} {release}"


def collect(root):
    """{suite: {checkpoint: {set: path}}} of the downloaded artifacts."""
    suites = defaultdict(lambda: defaultdict(dict))
    # A run that kept no screenshots (a targeted one) downloads no folder.
    if not Path(root).is_dir():
        return suites
    for folder in sorted(Path(root).iterdir()):
        match = ARTIFACT.fullmatch(folder.name)
        if not match:
            continue
        for png in folder.glob("*/*.png"):
            suites[png.parent.name][png.stem][match["set"]] = png
    return suites


def webp(path, quality):
    """The screenshot as a data URI, or None when it is not a readable image."""
    done = subprocess.run(
        ["cwebp", "-quiet", "-q", str(quality), str(path), "-o", "-"],
        capture_output=True,
        check=False,
    )
    if done.returncode or not done.stdout:
        return None
    return "data:image/webp;base64," + base64.b64encode(done.stdout).decode()


def explained(suite):
    """What the suite's code says of itself: its prose, its screenshots."""
    source = SUITES / f"{suite}.sh"
    return suite_notes.notes(source.read_text()) if source.is_file() else ([], [])


def about(found, shot):
    note = suite_notes.explain(found, shot)
    if note is None:
        return {}
    fields = ("line", "step", "detail", "comment", "how", "checks")
    return {name: getattr(note, name) for name in fields if getattr(note, name)}


def render(suites, title, encode, commit="", run=""):
    """The page, how many screenshots it has and the files that are none."""
    sets = sorted({s for shots in suites.values() for by in shots.values() for s in by}, key=column)
    paths = [p for shots in suites.values() for by in shots.values() for p in by.values()]
    with ThreadPoolExecutor(os.cpu_count()) as pool:
        images = dict(zip(paths, pool.map(encode, paths), strict=True))
    shots, prose = [], {}
    for suite, checkpoints in sorted(suites.items()):
        prose[suite], found = explained(suite)
        for name, by in sorted(checkpoints.items()):
            # Beside each image, the artifact it is in.
            good = {
                sets.index(s): [images[p], p.parent.parent.name] for s, p in by.items() if images[p]
            }
            if good:
                shots.append([suite, name, good, about(found, name)])
    data = {
        "title": title,
        "commit": commit,
        "run": run,
        "sets": [column(s)[1] for s in sets],
        "suites": prose,
        "shots": shots,
    }
    # "</" would end the script element the data sits in.
    page = TEMPLATE.read_text().replace("@DATA@", json.dumps(data).replace("</", "<\\/"))
    bad = [p for p, image in images.items() if not image]
    return page, len(paths) - len(bad), bad


def main(argv):
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--shots", required=True)
    parser.add_argument("--out", required=True)
    parser.add_argument("--title", default="Myna e2e screenshots")
    parser.add_argument("--commit", default="")
    parser.add_argument("--run", default="", help="the CI run's id")
    parser.add_argument("--quality", type=int, default=75)
    args = parser.parse_args(argv)
    page, count, bad = render(
        collect(args.shots), args.title, lambda p: webp(p, args.quality), args.commit, args.run
    )
    Path(args.out).write_text(page)
    print(f"{count} screenshots, {len(page) / 1e6:.1f} MB -> {args.out}")
    for path in bad:
        print(f"left out, not a readable image: {path}")


if __name__ == "__main__":
    main(sys.argv[1:])
