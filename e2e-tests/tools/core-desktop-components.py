#!/usr/bin/env python3
"""Pin and fetch the Ubuntu Core Desktop inputs the Core Desktop lane boots.

Every component snap of the image is published only as an asset of one
rolling GitHub release per repository (`desktop-26-latest`), replaced in
place, so the lane cannot name a version. It pins what it booted instead:
`core-desktop-components.json` records the ubuntu-core-desktop commit that
builds the image and the sha256 of every asset.

    core-desktop-components.py lock [--lock FILE] [--seed-manifest FILE] [--keep-recipe]
        Record the ubuntu-core-desktop head and the digests published now.
        --keep-recipe leaves the recipe commit where it is, so the weekly
        bump moves only the snaps: a newer recipe can ask for inputs the
        lane cannot read (colord.snap on 2026-12-21), and only a person
        moves it.
        With a built image's seed.manifest, also the store revisions the
        model resolved (kernel, mesa, ...), which otherwise float.
    core-desktop-components.py revisions [--lock FILE]
        Print the store pins, one `snap:rev` (build.sh --revision) per line.
    core-desktop-components.py fetch DIR [--lock FILE]
        Put every pinned snap in DIR under its build name, verified. A file
        already there with the pinned digest is kept, so a restored cache
        costs nothing. Exit 3 when upstream has replaced a pinned asset:
        the pin has expired and only a bump (`lock`) moves on.

The GitHub API is read with $GH_TOKEN (or $GITHUB_TOKEN) when set.
"""

import argparse
import hashlib
import json
import os
import sys
import tempfile
import urllib.request
from pathlib import Path

LOCK = Path(__file__).resolve().parent.parent / "core-desktop-components.json"
TAG = "desktop-26-latest"
UCD = "canonical/ubuntu-core-desktop"
UCD_BRANCH = "desktop/26"

# (repository, release asset, the name build.sh expects in snaps/): the
# amd64 GNOME set ubuntu-core-desktop's own build-image workflow downloads.
COMPONENTS = [
    ("canonical/pc-amd64-gadget-desktop", "pc-desktop.snap", "pc-desktop.snap"),
    ("canonical/ubuntu-core-desktop-snapd", "snapd.snap", "snapd.snap"),
    ("canonical/core-base-desktop", "core26-desktop.snap", "core26-desktop-variant.snap"),
    (
        "canonical/ubuntu-desktop-session-snap",
        "ubuntu-desktop-session.snap",
        "ubuntu-desktop-session.snap",
    ),
    ("canonical/gnome-desktop-runtime", "gnome-desktop-runtime.snap", "gnome-desktop-runtime.snap"),
    ("canonical/pipewire-snap", "pipewire.snap", "pipewire.snap"),
    ("canonical/accountsservice-snap", "accountsservice.snap", "accountsservice.snap"),
    ("canonical/provd-snap", "provd.snap", "provd.snap"),
    ("canonical/fprintd-snap", "fprintd.snap", "fprintd.snap"),
    ("canonical/boltd-snap", "bolt.snap", "bolt.snap"),
    ("canonical/geoclue-snap", "geoclue.snap", "geoclue.snap"),
    ("canonical/colord-snap", "colord.snap", "colord.snap"),
    ("canonical/ubuntu-desktop-a11y", "ubuntu-desktop-a11y.snap", "ubuntu-desktop-a11y.snap"),
    ("canonical/distrobox-snap", "distrobox.snap", "distrobox.snap"),
    ("canonical/ubuntu-toolbox-seed", "ubuntu-toolbox-seed.snap", "ubuntu-toolbox-seed.snap"),
    (
        "chris-bainbridge/ubuntu-desktop-provision",
        "ubuntu-desktop-init.snap",
        "ubuntu-desktop-init.snap",
    ),
]


class Expired(Exception):
    """A pinned asset is no longer what upstream publishes."""


def request(url, accept="application/vnd.github+json"):
    req = urllib.request.Request(url, headers={"Accept": accept, "User-Agent": "myna-ci"})
    token = os.environ.get("GH_TOKEN") or os.environ.get("GITHUB_TOKEN")
    if token:
        req.add_header("Authorization", f"Bearer {token}")
    return urllib.request.urlopen(req, timeout=60)


def api(path):
    with request(f"https://api.github.com/{path}") as r:
        return json.load(r)


def release_assets(repo):
    """{asset name: (sha256 hex, API download URL)} of the rolling release."""
    out = {}
    for a in api(f"repos/{repo}/releases/tags/{TAG}")["assets"]:
        digest = a.get("digest") or ""
        if not digest.startswith("sha256:"):
            raise SystemExit(f"{repo} {a['name']}: the release gives no sha256 digest")
        out[a["name"]] = (digest.removeprefix("sha256:"), a["url"])
    return out


# The snap names of COMPONENTS (core26-desktop-variant.snap is core26-desktop).
LOCAL = {name.removesuffix(".snap").removesuffix("-variant") for _, _, name in COMPONENTS}


def store_revisions(manifest_text):
    """{snap: revision} of the store snaps a seed.manifest lists. The
    components are pinned by digest instead: the manifest gives them x1, or
    1 when ubuntu-image could not assert them."""
    out = {}
    for line in manifest_text.splitlines():
        parts = line.split()
        if len(parts) == 2 and parts[1].isdigit() and parts[0] not in LOCAL:
            out[parts[0]] = int(parts[1])
    return out


def lock(path, seed_manifest=None, keep_recipe=False):
    recipe = (
        json.loads(path.read_text())[UCD]
        if keep_recipe
        else api(f"repos/{UCD}/commits/{UCD_BRANCH.replace('/', '%2F')}")["sha"]
    )
    pinned = {UCD: recipe, "snaps": []}
    for repo, asset, name in COMPONENTS:
        assets = release_assets(repo)
        if asset not in assets:
            raise SystemExit(f"{repo}: {TAG} has no {asset}")
        pinned["snaps"].append(
            {"repo": repo, "asset": asset, "as": name, "sha256": assets[asset][0]}
        )
    if seed_manifest is not None:
        pinned["store"] = store_revisions(seed_manifest.read_text())
    path.write_text(json.dumps(pinned, indent=2) + "\n")
    return pinned


def sha256(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for block in iter(lambda: f.read(1 << 20), b""):
            h.update(block)
    return h.hexdigest()


def fetch(pinned, dest, assets_of=None, download=None):
    """Make dest hold every pinned snap; return the names downloaded."""
    assets_of = assets_of or release_assets
    download = download or _download
    dest.mkdir(parents=True, exist_ok=True)
    fetched = []
    for snap in pinned["snaps"]:
        target = dest / snap["as"]
        if target.exists() and sha256(target) == snap["sha256"]:
            continue
        published = assets_of(snap["repo"]).get(snap["asset"])
        if published is None or published[0] != snap["sha256"]:
            now = published[0] if published else "nothing"
            raise Expired(
                f"{snap['repo']} {snap['asset']}: pinned {snap['sha256'][:12]}, "
                f"upstream now publishes {now[:12]}"
            )
        with tempfile.NamedTemporaryFile(dir=dest, delete=False) as tmp:
            download(published[1], tmp)
        if sha256(tmp.name) != snap["sha256"]:
            os.unlink(tmp.name)
            raise SystemExit(f"{snap['asset']}: download does not match its digest")
        os.replace(tmp.name, target)
        fetched.append(snap["as"])
    return fetched


def _download(url, out):
    with request(url, accept="application/octet-stream") as r:
        while block := r.read(1 << 20):
            out.write(block)


def main(argv=None):
    p = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    p.add_argument("command", choices=["lock", "fetch", "revisions"])
    p.add_argument("dir", nargs="?", type=Path)
    p.add_argument("--lock", type=Path, default=LOCK)
    p.add_argument("--seed-manifest", type=Path)
    p.add_argument("--keep-recipe", action="store_true")
    a = p.parse_args(argv)
    if a.command == "revisions":
        for snap, rev in sorted(json.loads(a.lock.read_text()).get("store", {}).items()):
            print(f"{snap}:{rev}")
        return 0
    if a.command == "lock":
        pinned = lock(a.lock, a.seed_manifest, a.keep_recipe)
        print(f"{a.lock}: {UCD}@{pinned[UCD][:12]}, {len(pinned['snaps'])} snaps")
        return 0
    if a.dir is None:
        p.error("fetch needs DIR")
    try:
        got = fetch(json.loads(a.lock.read_text()), a.dir)
    except Expired as e:
        print(f"pin expired: {e}; bump with `{Path(sys.argv[0]).name} lock`", file=sys.stderr)
        return 3
    print(f"{a.dir}: {len(got)} downloaded, the rest already pinned")
    return 0


if __name__ == "__main__":
    sys.exit(main())
