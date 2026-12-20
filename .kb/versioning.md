# Preface

How every artifact built from this tree gets its version, and why manifests carry `0.0.0`. Read before touching packaging, build scripts, or version reporting.

Read the top-level `.kb/agents.md` file before continuing below.


# Overview

The last annotated `vX.Y.Z` tag is the single version source. `dev/version.sh` produces `X.Y.Z` on the tag, `X.Y.Z+git<n>.<sha>` past it, and `0+git.<sha>` with no tag, appending `-dirty` only when packed paths differ from HEAD. Releasing is tagging; nothing in the tree is bumped.


# Important

- `version = "0.0.0"` in `client/Cargo.toml` and `server/pyproject.toml` is a permanent placeholder. Clients report `MYNA_VERSION`; the server reports `--version`, else `MYNA_VERSION`, else its snap adapter's `SNAP_VERSION`, else none (the placeholder is never reported).
- Inference snaps reference `myna-0.0.0-py3-none-any.whl` literally because `python-packages` cannot glob and bare-name installs via `find-links` risk index shadowing.
- Client builds fail without a staged `.version` or reachable git checkout; never fall back to Cargo's `0.0.0`.
- Never hardcode versions in packaging or hand-edit changelogs to fake one.


# Architecture

- **Snaps** - Build instances mount only the snap directory, so `version: git` cannot run. Each `<snap>-snap/dev/prepare.sh` calls `dev/stage-version.sh`, writing `version/version.metainfo.xml` for `parse-info` (not `craftctl set version`, which keeps stale values on incremental packs).
- **Client binaries** - `client/build-support/version.rs` emits `MYNA_VERSION` from staged `client/.version` (used by snap and deb builds), else `dev/version.sh` via `MYNA_REPO_ROOT` (needed by `cargo-mutants`) or two levels above the crate. Only HEAD and refs are watched, so dev builds never report `-dirty`.
- **Deb** - `myna-config-deb/build-source.sh` stages `.version` into the exported source tree (`myna-config-deb/AGENTS.md`).
- **Extension tarball** - `Makefile` runs `dev/version.sh` over the extension directory.
