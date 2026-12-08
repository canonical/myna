# Preface

What the workshops build from and how each input is pinned, so dev and CI environments only change in a commit. Read before editing `.workshop/` or diagnosing unexpected workshop rebuilds.

Read the top-level `.kb/agents.md` file before continuing below.


# Overview

Every workshop input is version- and sha256-pinned or frozen by date: the Ubuntu archive at one `snapshot.ubuntu.com` timestamp, the Rust toolchain and gate tools by release, crates and wheels by `Cargo.lock` and `uv.lock`. `.github/workflows/bump-pins.yml` advances the archive timestamp weekly and fast-forwards `main` only on green CI; everything else moves only when edited.


# Important

- No store SDKs: Workshop cannot pin a store SDK revision, so store releases silently rebuild layers above it. Write an in-project SDK instead.
- Every download in a hook pins a version and verifies a sha256. Never install from a branch, `latest`, or a piped installer script.
- Keep `project-pins` first in every workshop. Workshop hashes each layer with every layer below it, so moving the snapshot rebuilds everything and nothing above it can pull from a different archive.
- Hooks see only their own SDK directory. Where a pin must match a tree file (e.g. Rust toolchain vs `client/rust-toolchain.toml`), `make check` verifies parity.
- Workshop itself floats locally and in CI so both run the same release; a Workshop format change rebuilds layers once.
- Changing Ubuntu release is a manual edit to `base:` in `.workshop/*.yaml`; the weekly bump only tracks updates within the current release.


# Architecture

## What cannot be pinned

The base image (`ubuntu@26.04` for `myna`/`myna-shell`, `ubuntu@24.04` for `myna-noble`) is refreshed under LXD. The snapshot pin forces packages (including downgrades) to the pinned archive, so contents match, but a new image fingerprint still changes layer hashes and triggers a rebuild.

## CI caches

- **Apt (`.github/actions/apt-cache`)** - Runs `apt-cacher-ng` backed by the Actions cache and writes `.workshop/pins/apt-proxy`. When present, the pins hook switches sources to plain HTTP and routes apt through the proxy (avoiding slow/flaky direct `snapshot.ubuntu.com` fetches). Locally the file is absent and sources stay HTTPS. The proxy config requires `Remap-snapshot` so `apt-cacher-ng` does not follow redirects itself and serve mismatched by-hash indexes.
- **Snaps (`.github/actions/snaps`)** - Installs LXD and Workshop before `launch-workshop` runs (fresh download when the store answers, else cached from Actions) so store outages do not fail CI. Because `launch-workshop` then skips its own install steps, the action also tracks `6/stable` on LXD and opens the runner firewall to `workshopbr0`.
