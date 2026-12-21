"""myna-models: install the pinned model artifacts the registry lists.

    myna-models list [--snap S] [--family F] [--arch A] [--ids|--json]
    myna-models install ID... [--dest DIR | --prefix P] [--link] [--from DIR]
    myna-models verify [ID...] [--dest DIR | --prefix P]
    myna-models adopt DIR...
    myna-models stamp ID

Installs into $XDG_DATA_HOME/myna/models (or PREFIX/share/myna/models). The
only Myna program that uses the network.
"""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path
from typing import Any

from myna.models import fetch
from myna.models.registry import Artifact, RegistryError, load, select


def _describe(a: Artifact) -> dict[str, Any]:
    return {
        "id": a.id,
        "family": a.family,
        "model": a.model,
        "kind": a.kind,
        "snap": a.snap,
        "arch": list(a.arch),
        "size": a.size,
        "license": a.license,
        "files": [f.name for f in a.files],
    }


def _destination(args: argparse.Namespace) -> Path:
    return args.dest or fetch.default_dest(args.prefix)


def _pick(artifacts: dict[str, Artifact], ids: list[str]) -> list[Artifact]:
    unknown = [i for i in ids if i not in artifacts]
    if unknown:
        raise SystemExit(f"myna-models: unknown artifact {', '.join(unknown)}")
    return [artifacts[i] for i in ids]


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(prog="myna-models", description=__doc__.split("\n\n")[0])
    where = argparse.ArgumentParser(add_help=False)
    where.add_argument("--dest", type=Path, help="install root (default: the user's data dir)")
    where.add_argument("--prefix", type=Path, help="install under PREFIX/share/myna/models")
    parser.add_argument(
        "--registry", type=Path, help="registry directory (default: the shipped one)"
    )
    sub = parser.add_subparsers(dest="command", required=True)
    ls = sub.add_parser("list")
    ls.add_argument("--snap")
    ls.add_argument("--family")
    ls.add_argument("--arch")
    ls.add_argument("--ids", action="store_true")
    ls.add_argument("--json", action="store_true")
    ins = sub.add_parser("install", parents=[where])
    ins.add_argument("ids", nargs="+")
    ins.add_argument("--link", action="store_true", help="hardlink from the cache")
    ins.add_argument("--from", dest="source", type=Path, help="directory holding files with no url")
    ins.add_argument("--cache", type=Path, default=None)
    ver = sub.add_parser("verify", parents=[where])
    ver.add_argument("ids", nargs="*")
    stamp = sub.add_parser("stamp", help="print the provenance stamp an artifact carries")
    stamp.add_argument("id")
    ado = sub.add_parser("adopt")
    ado.add_argument("dirs", nargs="+", type=Path)
    ado.add_argument("--cache", type=Path, default=None)
    args = parser.parse_args(argv)

    try:
        artifacts = load(args.registry) if args.registry else load()
    except RegistryError as error:
        raise SystemExit(f"myna-models: {error}") from error
    if args.command == "list":
        chosen = select(artifacts, snap=args.snap, family=args.family, arch=args.arch)
        if args.json:
            print(json.dumps([_describe(a) for a in chosen], indent=2))
        else:
            for a in chosen:
                print(a.id if args.ids else f"{a.id}\t{a.family}\t{a.model}\t{a.size or '-'}")
        return 0
    if args.command == "stamp":
        (artifact,) = _pick(artifacts, [args.id])
        print(artifact.stamp or "")
        return 0
    if args.command == "adopt":
        cache = args.cache or fetch.default_cache()
        for directory in args.dirs:
            print(f"{directory}: adopted {fetch.adopt(artifacts, directory, cache)} files")
        return 0
    dest = _destination(args)
    if args.command == "verify":
        chosen = _pick(artifacts, args.ids) if args.ids else list(artifacts.values())
        bad = [
            a.id
            for a in chosen
            if a.kind != "export" and (dest / a.id).is_dir() and not fetch.installed(a, dest / a.id)
        ]
        for a in chosen:
            present = (dest / a.id).is_dir()
            print(f"{a.id}: {'FAILED' if a.id in bad else 'ok' if present else 'absent'}")
        return 1 if bad else 0
    cache = args.cache or fetch.default_cache()
    status = 0
    for a in _pick(artifacts, args.ids):
        try:
            path = fetch.install(
                a, dest, cache, link=args.link, source=args.source, progress=fetch.eprint
            )
        except fetch.FetchError as error:
            print(f"\nmyna-models: {error}", file=sys.stderr)
            status = 1
            continue
        print(f"\r{a.id}: {path}")
    return status


if __name__ == "__main__":
    sys.exit(main())
