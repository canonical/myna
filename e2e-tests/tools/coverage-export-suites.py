#!/usr/bin/env python3
"""One lcov export per suite and desktop set from a coverage run's artifacts.

    coverage-export-suites.py ARTIFACTS_DIR OBJECTS_DIR OUT_DIR [--jobs N]

ARTIFACTS_DIR holds the run's e2e-SET-SHARD artifacts as downloaded
(`gh run download RUN -p 'e2e-*'`): each has TAG-SUITE/out/prof/ (suite.profdata, or *.profraw) for
every suite its shard ran, written by an E2E_COVERAGE=1 run (ready.yml
-f coverage=true). OBJECTS_DIR holds the run's instrumented binaries, the
config-binary artifact (myna-config, myna-hud-host, snapbins/*): llvm-cov needs
those exact objects. Writes OUT_DIR/SET.SUITE.lcov for coverage-redundancy.py.
Needs the profdata and cov tools of the toolchain that built the objects (the
`rustc` on PATH is asked for them).
"""

import argparse
import concurrent.futures
import pathlib
import re
import subprocess
import sys

IGNORE = r"/\.cargo/|/rustc/|/registry/"


def set_name(artifact):
    """e2e-resolute-6 -> gnome-resolute; e2e-kde-stonking-6 -> kde-stonking."""
    m = re.fullmatch(r"e2e-(?:(xubuntu|kde)-)?([a-z]+)-\d+", artifact)
    if not m:
        return None
    return f"{m.group(1) or 'gnome'}-{m.group(2)}"


def suite_name(tag_suite, set_):
    """TAG-SUITE -> SUITE, TAG being the set (gnome's tag is the release only)."""
    release = set_.split("-", 1)[1]
    for tag in (set_, release):
        if tag_suite.startswith(tag + "-"):
            return tag_suite[len(tag) + 1 :].removesuffix("-lost-audio")
    return None


def jobs_of(artifacts):
    """{(set, suite): [profraw...]} (a lost-audio rerun's profiles count)."""
    found = {}
    for art in sorted(pathlib.Path(artifacts).iterdir()):
        set_ = set_name(art.name)
        if set_ is None:
            continue
        for prof in art.glob("*/out/prof"):
            suite = suite_name(prof.parent.parent.name, set_)
            raws = sorted([*prof.glob("*.profraw"), *prof.glob("*.profdata")])
            if suite and raws:
                found.setdefault((set_, suite), []).extend(raws)
    return found


def tools():
    sysroot = subprocess.run(
        ["rustc", "--print", "sysroot"], capture_output=True, text=True, check=True
    ).stdout.strip()
    host = subprocess.run(["rustc", "-vV"], capture_output=True, text=True, check=True).stdout
    triple = re.search(r"^host: (.*)$", host, re.M).group(1)
    return pathlib.Path(sysroot) / "lib/rustlib" / triple / "bin"


def objects(directory):
    d = pathlib.Path(directory)
    found = [d / "myna-config", d / "myna-hud-host", *sorted((d / "snapbins").glob("*"))]
    missing = [str(o) for o in found if not o.is_file()]
    if missing:
        sys.exit("coverage-export-suites: missing " + ", ".join(missing))
    return found


def export(key, raws, bins, out, tool_dir, work):
    set_, suite = key
    prof = work / f"{set_}.{suite}.profdata"
    subprocess.run(
        [tool_dir / "llvm-profdata", "merge", "-sparse", "-o", prof, *map(str, raws)],
        check=True,
        capture_output=True,
    )
    objs = [str(bins[0])]
    for b in bins[1:]:
        objs += ["-object", str(b)]
    target = out / f"{set_}.{suite}.lcov"
    with target.open("w") as f:
        subprocess.run(
            [
                tool_dir / "llvm-cov",
                "export",
                "-format=lcov",
                f"-instr-profile={prof}",
                f"-ignore-filename-regex={IGNORE}",
                *objs,
            ],
            check=True,
            stdout=f,
            stderr=subprocess.DEVNULL,
        )
    prof.unlink()
    return target.name


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("artifacts")
    ap.add_argument("objects")
    ap.add_argument("out")
    ap.add_argument("--jobs", type=int, default=8)
    args = ap.parse_args(argv)
    todo = jobs_of(args.artifacts)
    if not todo:
        sys.exit("coverage-export-suites: no profiles in " + args.artifacts)
    out = pathlib.Path(args.out)
    out.mkdir(parents=True, exist_ok=True)
    bins, tool_dir = objects(args.objects), tools()
    with concurrent.futures.ThreadPoolExecutor(args.jobs) as pool:
        futures = [pool.submit(export, k, v, bins, out, tool_dir, out) for k, v in todo.items()]
        for f in concurrent.futures.as_completed(futures):
            print(f.result())


if __name__ == "__main__":
    main()
