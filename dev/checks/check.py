#!/usr/bin/env python3
"""Path-filtered dispatch to Make's static gates, without a second CI interface."""

import argparse
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
CHECKS = {
    "test-dev": (
        "dev/",
        "client/myna-graphs/",
        "install/",
        "e2e-tests/",
        "tests/",
        "server/src/myna/benchmarker/",
        "funasr-snap/",
        "indicconformer-snap/",
        "nemotron-snap/",
        "parakeet-snap/",
        "whisper-snap/",
    ),
    "lint-client": ("client/",),
    "lint-suppressions": ("client/", "dev/", "server/", "tests/", "e2e-tests/"),
    "lint-server": (
        "server/",
        "dev/",
        "tests/lib/",
        "tests/testflinger/",
        "e2e-tests/tools/",
    ),
    "lint-snaps": ("client/myna-config/", "client/myna-control/", "client/myna-text/", "dev/"),
    "lint-shell": (
        "client/",
        "server/",
        "dev/",
        "e2e-tests/",
        "tests/",
        "extensions/",
        "myna-config-deb/",
        "install/",
    ),
    "lint-workflows": (".github/workflows/",),
    "lint-client-deps": ("client/",),
    "lint-boundary": ("client/", "server/", "extensions/", "dev/checks/"),
    "lint-clock": ("client/", "dev/checks/"),
    "lint-default-context": ("client/myna-desktop/", "client/myna-settings/", "dev/checks/"),
    # Every changed file is read for markers, whatever its path: see select().
    "lint-conflict-markers": (),
    "lint-deb-crates": ("client/", "myna-config-deb/", "dev/checks/"),
    "i18n-check": ("client/", "dev/i18n.sh"),
    "lint-api": ("api/", "client/myna-desktop/", "server/src/myna/", "dev/gen_api.py"),
    "lint-kb-links": (
        "client/",
        "server/",
        "dev/",
        "e2e-tests/",
        "tests/",
        "extensions/",
        "install/",
        "myna-config-deb/",
    ),
}


def select(files: list[str] | None, only: str | None) -> list[str]:
    if only is not None:
        names = list(dict.fromkeys(name.strip() for name in only.split(",")))
        unknown = [name for name in names if name not in CHECKS]
        if unknown:
            raise ValueError(f"unknown check(s): {', '.join(unknown)}; use --list")
        return names
    if files is None:
        return list(CHECKS)
    selected = set()
    for path in files:
        selected.add("lint-conflict-markers")
        if path.endswith("AGENTS.md") or "/.kb/" in f"/{path}":
            selected.add("lint-kb-links")
            continue
        if path.endswith(".md") or path.startswith(("docs/", "specs/", ".kb/")):
            continue
        if path == "Makefile" or path.startswith((".workshop/", "dev/checks/")):
            return list(CHECKS)
        matched = False
        for name, prefixes in CHECKS.items():
            if path.startswith(prefixes) or (
                "-snap/" in path and name in {"lint-snaps", "lint-shell", "lint-server"}
            ):
                matched = True
                if name == "lint-shell" and not (
                    path.endswith(".sh")
                    or "/hooks/" in path
                    or "/scripts/" in path
                    or "/engines/" in path
                ):
                    continue
                selected.add(name)
        if not matched:
            # New components must not silently escape the gates.
            return list(CHECKS)
    return [name for name in CHECKS if name in selected]


def changed_files(root: Path, mode: str, base: str) -> list[str]:
    def git(*args: str) -> list[str]:
        result = subprocess.run(  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
            ["git", *args],  # noqa: S607 - resolved from PATH; approval in lint-suppressions.toml
            cwd=root,
            capture_output=True,
            check=False,
        )
        if result.returncode:
            raise ValueError(
                f"cannot compare with {base!r}: {result.stderr.decode(errors='replace').strip()}; "
                "fetch the ref or pass --base <ref>"
            )
        return [
            item.decode(errors="surrogateescape") for item in result.stdout.split(b"\0") if item
        ]

    options = ("--name-only", "-z", "--no-renames")
    if mode == "staged":
        return git("diff", "--cached", *options)
    # Merge-base includes branch commits; diff against it also includes staged
    # and unstaged edits. No rename detection retains both affected paths.
    merge = subprocess.run(  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
        ["git", "merge-base", base, "HEAD"],  # noqa: S607 - resolved from PATH; approval in lint-suppressions.toml
        cwd=root,
        check=False,
        capture_output=True,
        text=True,
    )
    if merge.returncode:
        raise ValueError(
            f"cannot compare with {base!r}: {merge.stderr.strip()}; "
            "fetch the ref or pass --base <ref>"
        )
    return sorted(
        set(
            git("diff", *options, merge.stdout.strip())
            + git("ls-files", "--others", "--exclude-standard", "-z")
        )
    )


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    modes = parser.add_mutually_exclusive_group()
    for mode in ("all", "changed", "staged"):
        modes.add_argument(f"--{mode}", dest="mode", action="store_const", const=mode)
    parser.set_defaults(mode="all")
    parser.add_argument("--base", default="origin/main")
    parser.add_argument("--only", help="comma-separated Make gate names; overrides path filtering")
    parser.add_argument(
        "--list", action="store_true", help="list selected gates without running them"
    )
    args = parser.parse_args(argv)
    try:
        files = (
            None
            if args.mode == "all" or args.only is not None
            else changed_files(ROOT, args.mode, args.base)
        )
        names = select(files, args.only)
    except ValueError as error:
        parser.error(str(error))
    if args.list:
        sys.stdout.write(("\n".join(names) if names else "(no relevant checks)") + "\n")
        return 0
    failed = False
    for name in names:
        sys.stdout.write(f"check: {name}\n")
        sys.stdout.flush()
        try:
            rc = subprocess.run(  # noqa: S603 - trusted local argv; approval in lint-suppressions.toml
                ["make", "--no-print-directory", name],  # noqa: S607 - resolved from PATH; approval in lint-suppressions.toml
                cwd=ROOT,
                check=False,
            ).returncode
        except OSError as error:
            sys.stderr.write(f"check: cannot run {name}: {error}\n")
            rc = 127
        if rc:
            sys.stderr.write(
                f"check: FAIL {name} (exit {rc}); "
                f"retry: python3 dev/checks/check.py --only {name}\n"
            )
            failed = True
    if not names:
        sys.stdout.write("check: no relevant checks\n")
    return int(failed)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
