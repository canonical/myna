# `dev/` — developer scripts

Everything here is a tool for working *on* Myna. Nothing here is shipped.

## Checks and heavy commands

`make check` remains the static CI/human entry point. It dispatches the same
named Make gates through `dev/checks/check.py`; `make preflight` still runs
check, test and coverage-gate. No branch, PR-title or review rules are added.

```shell
make check                                  # all static gates, CI default
make check CHECK_ARGS='--changed'            # branch + local edits + untracked
make check CHECK_ARGS='--changed --base HEAD' # local edits only
make check CHECK_ARGS='--staged'             # gates relevant to the index
make check CHECK_ARGS='--only lint-server'   # explicit gate, no Git filtering
python3 dev/checks/check.py --staged --list   # preview a hook's selection
make test-dev                               # runner + suppression self-tests
```

`--changed` compares the working tree with the merge-base of `origin/main`
(or `--base REF`). Deletions and both sides of renames count. `--staged`
selects paths from the index, but gates validate the working tree, not an
isolated index snapshot: keep unstaged edits out of a commit you are checking.
The runner selects gates, not individual inputs to each gate. Global build
configuration and unknown code paths conservatively select all gates.
Documentation-only paths outside component inputs select none. `--only`
overrides filtering; bad names or Git refs fail with an actionable diagnostic.
A hook can invoke `make check CHECK_ARGS='--staged'`; no hook is installed by
this repository.

Snap and deb builds and Make's E2E/spread commands fill the machine, and acquire
one host-wide `flock`, including on CI. The Workshop suites do not: they run side
by side, and beside those of another checkout. The lock covers snap
fetch, preparation and packing together, and E2E provision plus suites together.
The inherited descriptor makes nested builds reentrant and keeps the lock
alive in child processes if their parent dies. Do not delete the lock file:
replacing its inode defeats mutual exclusion.

Gate timing starts after lock acquisition, excluding host contention from the
reported execution time.

The default is `/var/tmp/myna-heavy-build.lock` (disk-backed, shared across
users and worktrees). Set `MYNA_HEAVY_LOCK` consistently for **all** builders on
a host if a different shared writable location is needed. The parent directory
must already exist. Direct tool invocations must opt into the same wrapper:

```shell
python3 dev/checks/heavy.py -- e2e-tests/run-suite.sh
```

The lock does not move a workload to chug, repair VM storage placement or stop
VMs automatically. Existing VM lifecycle and chug-only heavy-work rules still
apply. A command holding the lock must not wait for an independently launched
(non-inheriting) command that also needs it.

## The lab: try a desktop change in seconds

The inner loop of a change to a desktop client (captions window, HUD) is
`dev/lab/check.sh`, not a snap, a deb or an e2e suite. It syncs the tree to
the lab host, builds the binaries there into one target directory every
checkout shares, boots a copy of each target's provisioned e2e VM, runs a
probe beside the binaries and brings back what it saw:

```shell
MYNA_LAB_HOST=chug dev/lab/check.sh --bin myna-captions \
    --probe dev/lab/probes/captions-window.sh --files dev/lab/probes/fake-daemon.py
```

Myna Settings needs no probe of its own, only a file of the e2e suites' driver
steps (`e2e-tests/tools/shot-driver.py` lists them). It runs on GNOME, Plasma
and Xfce with the real Parakeet and Whisper; a step that fails leaves
`failed.png`:

```shell
MYNA_LAB_HOST=chug dev/lab/check.sh --steps dev/lab/probes/when-to-transcribe.steps
```

That takes 32 s on the three desktops at once, where the `setups` suite takes
11 minutes.

Measured 2026-12-20 on chug, Kubuntu 26.04 and Xubuntu 24.04 at once: 61 s
with a cold target directory, 33 s after a one-file edit (build 1 s, desktop
up 15-17 s, probe 10-14 s). Snaps, debs, suites and the platform matrix are
the merge bar, run once at the end. A lab host is any machine with LXD and the
e2e VMs provisioned (`e2e-tests/README.md`); `dev/lab/setup-host.sh` adds the
nightly refresh of those VMs, so no run updates a VM itself.

A binary built on the host links the host's glibc, newer than the noble
VMs': `check.sh` builds what a noble target runs in a noble container
(`lab-build-noble` on the lab host, `dev/lab/noble-builder.sh`; it
shares the lab directory and Rust toolchain, installs its build packages the
first time, and uses `target-noble/`), so every release's VM runs its own
build. The container's packages cover the client workspace; a crate with
another system library needs it added there.

## Script audit

The audit cross-checked tracked consumers in `Makefile`, `.workshop/`,
`.github/workflows/`, every `*-snap/`, `e2e-tests/`, server/client tests and live
knowledge/docs. Dynamic imports and shell globs count as consumers. Frozen
`specs/` references do not establish a live consumer.

- Removed `adapter_coverage.py`: an unreferenced legacy adapter factory and
  separate coverage merge path, superseded by `make exercise` and the coverage
  populations reports. Its three-backend list had already diverged from the
  server CLI. Historical specs are left unchanged.
- Retained release/cache scripts used only by workflows; snap staging helpers
  used by packaging; smoke probes used by the snap matrix; plugin recording,
  synthesis and model exporters used as documented manual tools.
- Retained `purge.sh`, `ibus-doctor.sh` and `capabilities.py`: intentionally
  standalone installation/diagnostic tools, not dead because Make omits them.
- Retained `coverage_lib.py`: imported by coverage reports/tests. Check dispatch,
  host locking and their self-tests are grouped in `dev/checks/`; existing
  coverage helpers stay together to avoid breaking their test/workshop imports.

## Benchmarking lives elsewhere

There is one benchmarking tool, `myna.benchmarker`
(`server/src/myna/benchmarker/`): corpus builders, the clip scorer, the snap
sweep, the aggregator and the environment guard. Run it in-tree with the
`make bench-*` targets, or pack it for external testers with `make build-bench`
(`myna-bench.pyz`). It has no dependency on this directory, which is what lets
the same code run from a checkout and from a tester's download.

```shell
make bench-check          # is this machine fit to benchmark on?
make bench-plan           # every row the sweep would produce; no root
make bench-run            # the sweep (sudo: installs and purges snaps)
make bench-aggregate      # re-print the table
```

Only the two configs stayed here:

| File | What it is |
| --- | --- |
| `bench.yaml` | The in-repo sweep: which snaps, which axes. Same format as the example below; its `files:` globs point into the `*-snap/` directories of this tree. |
| `bench.yaml.example` | The template testers edit, pointing at downloaded artefacts instead. Carries the annotated schema both files share. |

## What is here

| Script | What it does |
| --- | --- |
| `generate_fixtures.py` | Synthetic espeak fixture tier for the offline test suite. Not a WER corpus — the synthetic voice is out of distribution and scores misleadingly across architectures. |
| `synth_cues.py` | Synthesizes the daemon's sound sets (start, stop and error each) into `client/myna-audio/sounds/<set>/`; `uv run dev/synth_cues.py`. Seeded and bit-exact, so a rerun reproduces the committed `.oga` files. |
| `myna-models`, `parakeet/fetch_parakeet_onnx.py` | Run the tree's `myna-models` fetcher (the pinned model registry's installer), and stage the parakeet int8 bundle through it for non-snap adapter runs. The snaps' `dev/download-models.sh` call it. |
| `model-pin.sh`, `lint-packages.sh`, `version.sh`, `stage-version.sh`, `publish-snap.sh`, `release-notes.sh`, `release-candidate.sh`, `release-ready.sh` | Snap staging, packaging checks, the git-derived version every build carries, store upload (`make publish-<snap>`), the release-notes draft (`make release-notes`) the check that a release tag was first a candidate, and the check that the store and the PPA serve a release. |
| `spread-build.sh`, `spread-image.sh` | Confined end-to-end (spread) harness. |
| `coverage_populations.py`, `coverage_lib.py`, `gjs_coverage.py`, `patch_cov.py` | Coverage reports and gates behind `make coverage`. |
| `dev-up.sh`, `dev-up-smoke.sh` | The tree's daemon, Settings and one backend on the host session in place of the snap daemon (`make dev-up`, `make dev-down`); the smoke dictates a clip through them on a private bus (`make dev-up-smoke`). See `.kb/dev-core.md`. |
| `exercise.sh`, `gated-tests.sh`, `transcribe.py`, `capabilities.py` | Manual drivers for a running server. |
| `nested-session.sh` | Runs a command (a headless GNOME Shell, a GTK probe) on a private session bus and a private `XDG_RUNTIME_DIR`, so its AT-SPI bus and Wayland socket cannot clobber the host desktop's. `NESTED_SHARE_AUDIO=1` links the host's PipeWire in. |
| `try-desktop.sh` | A desktop VM (GNOME, Xubuntu or Kubuntu) running HEAD's snap and deb with the host's audio; `make try-desktop`, see e2e-tests/README.md. |
| `lab/` | The lab: `lab/check.sh` builds client binaries on a lab host (`MYNA_LAB_HOST`), runs a probe in copy-on-write copies of the e2e desktop VMs and brings back screenshots, about 30 s a round; `lab/setup-host.sh` makes a machine a lab host, with the nightly VM refresh. See below. |
| `i18n.sh`, `ibus-doctor.sh` | Translation templates, IBus diagnosis. |
| `purge.sh` | Remove every trace of a Myna install (snaps, snapd flag, shortcuts, dconf, stray files) to test a fresh install; `--deb` also purges myna-config. |
