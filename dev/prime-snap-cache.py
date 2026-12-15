#!/usr/bin/env python3
"""Fill a snapd download cache with what Settings' onboarding installs.

usage: prime-snap-cache.py CACHE_DIR [CHANNEL]

Asks the store (the same refresh endpoint snapd uses) for the current
revisions of myna and myna-parakeet on CHANNEL (default latest/edge/main),
of the components the setup plan fetches and of the stable snaps they pull in, and makes
sure CACHE_DIR holds each download under its sha3-384, snapd's own cache
key. A blob is taken from the other e2e caches on this machine when one has
it, else downloaded once. Prints one "name revision blob" line per download
on stdout; progress goes to stderr.

A stale cache cannot hand over an old revision: snapd looks the blob up by
the hash the store answers with, so a moved revision is simply absent here
and is fetched by this script, once.
"""

import glob
import hashlib
import json
import os
import platform
import shutil
import sys
import urllib.request

CHANNEL = sys.argv[2] if len(sys.argv) > 2 else "latest/edge/main"
ARCH = {"x86_64": "amd64", "aarch64": "arm64"}[platform.machine()]
# What installing myna drags in on a bare machine: its base, snapd and the
# runtime and theme snaps it plugs (the two content snaps are ~1 GB).
STABLE = ["bare", "snapd", "core24", "gtk-common-themes", "gnome-46-2404", "mesa-2404"]
SNAPS = [(n, "latest/stable") for n in STABLE]
SNAPS += [("myna", CHANNEL), ("myna-parakeet", CHANNEL)]
COMPONENTS = {"model-parakeet-int8"}


def refresh():
    actions = [{"action": "install", "instance-key": n, "name": n, "channel": c} for n, c in SNAPS]
    body = json.dumps(
        {
            "context": [],
            "actions": actions,
            "fields": ["download", "revision", "resources"],
        }
    ).encode()
    req = urllib.request.Request(
        "https://api.snapcraft.io/v2/snaps/refresh",
        body,
        {
            "Content-Type": "application/json",
            "Snap-Device-Series": "16",
            "Snap-Device-Architecture": ARCH,
        },
    )
    with urllib.request.urlopen(req, timeout=60) as r:  # noqa: S310 - trusted HTTPS model/store endpoint
        return json.load(r)["results"]


def sha3(path):
    h = hashlib.sha3_384()
    with open(path, "rb") as f:
        while chunk := f.read(1 << 20):
            h.update(chunk)
    return h.hexdigest()


def others(name):
    for d in range(4):
        pat = os.path.expanduser(f"~/{'*/' * d}e2e-tests/.run/snapd-cache/{name}")
        yield from glob.glob(pat)


def ensure(cache, label, rev, dl):
    name = dl["sha3-384"]
    dest = os.path.join(cache, name)
    if os.path.exists(dest):
        print(f"== {label} r{rev}: cached", file=sys.stderr)
    else:
        src = next(others(name), None)
        part = dest + ".part"
        if src:
            print(f"== {label} r{rev}: from {src}", file=sys.stderr)
            shutil.copyfile(src, part)
        else:
            print(f"== {label} r{rev}: downloading {dl['size'] >> 20} MiB", file=sys.stderr)
            with urllib.request.urlopen(dl["url"], timeout=120) as r, open(part, "wb") as f:  # noqa: S310 - trusted HTTPS model/store endpoint
                shutil.copyfileobj(r, f, 1 << 20)
        if sha3(part) != name:
            os.unlink(part)
            sys.exit(f"{label} r{rev}: download does not match its sha3-384")
        os.rename(part, dest)
    print(label, rev, name)


def main():
    cache = sys.argv[1]
    os.makedirs(cache, exist_ok=True)
    for res in refresh():
        if res["result"] != "install":
            sys.exit(f"{res.get('name')}: {res.get('error')}")
        snap = res["snap"]
        ensure(cache, res["name"], snap["revision"], snap["download"])
        for c in snap.get("resources", []):
            if c["name"] in COMPONENTS:
                ensure(cache, f"{res['name']}+{c['name']}", c["revision"], c["download"])


main()
