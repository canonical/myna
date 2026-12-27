#!/usr/bin/env python3
"""Keep ppa:charles05/myna-edge under its quota, and see an upload land.

    edge_ppa.py prune [--keep N] [--dry-run]
    edge_ppa.py wait UPLOADED_FILE [--minutes M]

prune deletes every publication of myna-config (live or superseded) except those of the N newest
commits (the git<n> of the version), which frees what Launchpad counts against
the PPA's 8 GiB. It needs the PPA owner's credentials: LP_CREDENTIALS holds a
launchpadlib credentials file (an OAuth token with write access to the PPA).

wait reads the lines `SERIES VERSION` upload-edge.sh wrote for what it dput,
and fails unless the PPA publishes every one in time: dput says "Successfully
uploaded" even when Launchpad rejects the upload afterwards (over quota, a
silent key). It asks anonymously.
"""

import argparse
import os
import re
import sys
import tempfile
import time

PPA_OWNER = "charles05"
PPA_NAME = "myna-edge"
SOURCE = "myna-config"
# Superseded counts against the quota until it is deleted: it is where every
# publication ends up once a newer commit lands.
HELD = ("Pending", "Published", "Superseded")


def commit_number(version):
    """The git<n> of 0.3.3+git2002.c23ec8a24-0ubuntu1~26.04~edge1, or None."""
    m = re.search(r"\+git(\d+)\.", version)
    return int(m.group(1)) if m else None


def superseded(publications, keep):
    """The publications to delete: [(commit number, version, ref)] minus the
    ones of the `keep` newest commits. A version with no commit number (a
    release build) is never touched."""
    numbers = sorted({n for n, _, _ in publications if n is not None}, reverse=True)
    kept = set(numbers[:keep])
    return [p for p in publications if p[0] is not None and p[0] not in kept]


def series_of(pub):
    """The series of a source publication, or of a binary one (whose link ends in the arch)."""
    link = getattr(pub, "distro_series_link", None)
    if link is None:
        link = pub.distro_arch_series_link.rsplit("/", 1)[0]
    return link.rsplit("/", 1)[-1]


def prunable(found, keep):
    """What prune may delete: the publications `superseded` names that are
    themselves Superseded, minus the newest of each series. Never a Published
    or Pending one, however old: when the newest uploads are rejected, the
    last working build is what edge users install."""
    newest = {}
    for n, _, pub in found:
        s = series_of(pub)
        if n is not None and n > newest.get(s, -1):
            newest[s] = n
    return [
        (n, v, pub)
        for n, v, pub in superseded(found, keep)
        if pub.status == "Superseded" and n != newest.get(series_of(pub))
    ]


def missing(wanted, published):
    """The (series, version) pairs of `wanted` that `published` lacks."""
    return [w for w in wanted if w not in published]


def read_uploaded(path):
    pairs = []
    with open(path) as f:
        for line in f:
            if line.strip():
                series, version = line.split()
                pairs.append((series, version))
    return pairs


def ppa(lp):
    return lp.people[PPA_OWNER].getPPAByName(name=PPA_NAME)


def login_owner():
    creds = os.environ.get("LP_CREDENTIALS")
    if not creds:
        sys.exit("edge_ppa: LP_CREDENTIALS is not set")
    from launchpadlib.launchpad import Launchpad

    with tempfile.NamedTemporaryFile("w", suffix=".creds") as f:
        f.write(creds)
        f.flush()
        os.chmod(f.name, 0o600)
        return Launchpad.login_with(
            "myna-edge-prune", "production", credentials_file=f.name, version="devel"
        )


def held(archive):
    """Every publication of the source that still counts against the quota,
    as [(commit number, version, ref)]."""
    found = []
    for status in HELD:
        for pub in archive.getPublishedSources(source_name=SOURCE, status=status):
            found.append(
                (commit_number(pub.source_package_version), pub.source_package_version, pub)
            )
    return found


def held_binaries(archive):
    """The Superseded binary publications (the debs, each arch; Launchpad removes their dbgsym in its own time) as
    [(commit number, version, ref)]: they count against the quota until Launchpad removes them,
    a day on, and a run of main commits makes more of them than that day clears."""
    found = []
    for pub in archive.getPublishedBinaries(status="Superseded"):
        # Launchpad refuses to delete a ddeb on its own (HTTP 400); it removes the ones of a deleted deb on its own schedule.
        if pub.binary_package_name.endswith("-dbgsym"):
            continue
        found.append((commit_number(pub.binary_package_version), pub.binary_package_version, pub))
    return found


def prune(args):
    archive = ppa(login_owner())
    found = held(archive)
    doomed = prunable(found, args.keep)
    print(
        f"edge_ppa: {len(found)} held publications, deleting {len(doomed)}, keeping {args.keep} commits"
    )
    for _, version, pub in doomed:
        print(f"  {series_of(pub)} {version}")
        if not args.dry_run:
            pub.requestDeletion(removal_comment="superseded by a newer main commit")
    binaries = prunable(held_binaries(archive), args.keep)
    shown = binaries[: args.max_binaries]
    print(f"edge_ppa: {len(binaries)} superseded binaries to delete, deleting {len(shown)}")
    for _, _, pub in shown:
        if not args.dry_run:
            pub.requestDeletion(removal_comment="superseded by a newer main commit")


def why(archive):
    """What the PPA shows of a rejected upload: nothing, since Launchpad rejects an over-quota or
    badly signed upload before it has a queue row and mails the signing key's address."""
    superseded_binaries = sum(1 for _ in archive.getPublishedBinaries(status="Superseded"))
    return (
        "edge_ppa: Launchpad lists no queue row for them: an upload it rejects (over the "
        f"{archive.authorized_size} MiB quota, an orig tarball that differs from the one already "
        "uploaded, an unknown signing key) is mailed to the signer and never queued. "
        f"The archive holds {superseded_binaries} Superseded binary publications, which count "
        "against the quota until Launchpad removes them."
    )


def wait(args):
    from launchpadlib.launchpad import Launchpad

    wanted = read_uploaded(args.uploaded)
    if not wanted:
        sys.exit("edge_ppa: nothing was uploaded")
    deadline = time.time() + args.minutes * 60
    while True:
        lp = Launchpad.login_anonymously("myna-edge-check", "production", version="devel")
        archive = ppa(lp)
        published = set()
        for series, version in wanted:
            pubs = archive.getPublishedSources(
                source_name=SOURCE, version=version, exact_match=True
            )
            if any(p.distro_series_link.rsplit("/", 1)[-1] == series for p in pubs):
                published.add((series, version))
        left = missing(wanted, published)
        if not left:
            print(f"edge_ppa: all {len(wanted)} uploads are published")
            return
        if time.time() > deadline:
            sys.exit(
                "edge_ppa: not published after "
                f"{args.minutes} min: "
                + ", ".join(f"{s} {v}" for s, v in left)
                + "\n"
                + why(archive)
            )
        time.sleep(60)


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    sub = ap.add_subparsers(dest="cmd", required=True)
    p = sub.add_parser("prune")
    p.add_argument("--keep", type=int, default=3, help="newest commits to keep")
    p.add_argument("--dry-run", action="store_true")
    p.add_argument(
        "--max-binaries", type=int, default=400, help="superseded binaries deleted per run"
    )
    p.set_defaults(fn=prune)
    w = sub.add_parser("wait")
    w.add_argument("uploaded")
    w.add_argument("--minutes", type=int, default=30)
    w.set_defaults(fn=wait)
    args = ap.parse_args(argv)
    args.fn(args)


if __name__ == "__main__":
    main()
