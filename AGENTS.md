# Preface

Use this file for repository-wide orientation. Before changing a subsystem, read its local `AGENTS.md` and only the knowledge documents relevant to the task.

Read the top-level `.kb/agents.md` file before continuing below.

# Overview

Myna is an offline speech-to-text system for Ubuntu Desktop. A Rust client captures microphone audio, drives dictation sessions, and injects committed text into the focused application. Inference backends are separate processes that receive audio over a Unix socket. The core is packaging-agnostic: it ships as strictly confined snaps, and runs the same from `make install` with no snapd.

The repository also contains model evaluation, benchmarking, packaging, and desktop integration tooling. Durable agent knowledge belongs in nearby `.kb/` documents; user instructions remain in README files; merged feature specifications under `specs/` are historical snapshots rather than live documentation.

# Important

- **Checking an edit takes about a minute, never a suite.** Pick the smallest check that answers the question, on the lab host (`MYNA_LAB_HOST`), and run the slow ones once, on the finished change:

  | Question | Run | Takes |
  |---|---|---|
  | Does the logic work? | `make test-client-hermetic TEST='--workspace --test <file>'` or `make test-server TEST='<pytest args>'` | seconds once built |
  | Does Myna Settings show or do it? | `dev/lab/check.sh --steps FILE` (example: `dev/lab/probes/when-to-transcribe.steps`) | ~30 s after an edit, three desktops |
  | Does the captions window, HUD or anything a desktop draws do it? | `dev/lab/check.sh --bin NAME --probe FILE` | ~30-60 s |
  | Is an e2e suite's new or failing step right? | the same steps through `--steps`, not the suite | ~1 min |
  | Is it ready to merge? | the touched e2e suite once, `make preflight`, CI | 10+ min |

  Before starting anything over two minutes, say what it answers that a row above cannot. When the lab cannot do something, extend it; do not fall back to a suite, a snap or deb build, or a hand-made VM. Details: `.kb/verification.md`, `dev/README.md`.
- A change is done when `make check` and `make test-<component>` are green for every component touched, and `make coverage-gate` passes its patch gate when logic was added or moved. `make preflight` is the merge bar. The rules, the red/green test discipline and when to reach for mutation testing are in `.kb/verification.md`.
- Never start a headless or nested GNOME Shell (or a GTK app on a private bus) on the host except through `dev/nested-session.sh`, scratch probes included. Under a bare `dbus-run-session` it spawns its own AT-SPI bus launcher in the host's `XDG_RUNTIME_DIR`, which replaces the desktop's live a11y socket and leaves Orca unable to start until the user logs out.
- Everything built from the tree carries one version, `dev/version.sh`'s, derived from the last `vX.Y.Z` tag: the snaps, the deb, the client binaries and the extension tarball. Releasing is tagging; the Cargo and pyproject `0.0.0` versions are placeholders, never bumped. Never hardcode a version in packaging. See `.kb/versioning.md`, and `.kb/releasing.md` for cutting a release.
- Charles' task graph (`~/myna-plan`, `python3 -I ~/myna-plan/plan.py`) holds all open Myna work. Keeping it current is a top priority, not a wrap-up chore: after every turn, update the touched tasks (status, Handoff, SHAs), file new findings and open questions as tasks, fix or drop stale ones, then run `plan.py check` and `plan.py html`. Rules: `~/myna-plan/AGENTS.md`.

# Architecture

Myna has three primary boundaries:

- The Rust workspace in `client/` owns capture, orchestration, desktop activation, text injection, and user settings.
- The Python project in `server/` owns the shared server contract, inference adapters, server process, testbed, and benchmarker.
- Packagings wrap that core and hold no product logic. The `*-snap/` directories package the orchestrator and inference backends, with model weights and runtimes as snap components; `install/` is the snapless install with systemd user units (`.kb/install.md`).

Desktop integration goes through the platform layer: processes name its contracts in `client/myna-platform`, never GNOME, IBus, Mutter, xfconf or X11 (`client/.kb/platform-layer.md`).

The client pushes PCM to a backend; backends never access the microphone. Both language implementations express the same session contract, but code and tests are the source of truth for wire details.

# Directory

- `client/` - Rust workspace for the dictation client and desktop integration.
- `server/` - Python inference server, adapters, testbed, and benchmarker.
- `*-snap/` - Snap packaging for the client and each inference family.
- `myna-config-deb/` - Debian packaging for Myna Settings, which ships outside the snap.
- `extensions/` - GNOME Shell integration.
- `install/` - The packaging-neutral `make install` layout script, the systemd user units it ships and the live check that proves them.
- `dev/` - Development, packaging, benchmark, and quality-gate scripts.
- `docs/` - Human-run system test plans and multilingual test passages.
- `specs/` - Frozen feature-design artifacts retained for historical context.
- `e2e-tests/` - Myna Settings and dictation driven through AT-SPI on fresh LXD desktop VMs (GNOME, or Xubuntu or Kubuntu via `E2E_DESKTOP`).
- `tests/` - Confined end-to-end tests (spread), the Testflinger lab-hardware run, and the AppArmor denial gate that spread, e2e and Testflinger share (`tests/lib/`).

# Documents

- `.kb/agents.md` - Rules for reading and maintaining the agent knowledge base.
- `.kb/repository-layout.md` - Repository boundaries and placement rules.
- `.kb/session-contract.md` - Durable cross-language session and streaming semantics.
- `.kb/system-architecture.md` - High-level runtime components and trust boundaries.
- `.kb/build-inputs.md` - How every workshop input is pinned, and the weekly apt snapshot bump.
- `.kb/versioning.md` - The single version source, how each artifact receives it, and why the manifests say `0.0.0`.
- `.kb/releasing.md` - Cutting a release: version choice, notes in the tag, what is published from it.
- `.kb/plugin-evals.md` - Eval sets for text plugins: format, runner, recording, scoring and known misses.
- `.kb/install.md` - What `make install` installs, the socket-activated units, and how they are proven.
- `.kb/dev-core.md` - Running the tree's daemon, Settings and a backend without snaps (`make dev-up`), and the audit of where snaps differ from the raw core.
- `.kb/ci-tiers.md` - What GitHub runs for a push, a pull request and a merge candidate, and the check that gates main.
- `.kb/packaging-agnostic-core.md` - Settled decisions for the snap-free core: boundary gate, offline models, compat, CLI as proving consumer, install layout.
- `.kb/verification.md` - What done means: the gates, patch coverage, red/green tests and scoped mutation testing.
- `client/AGENTS.md` - Rust client architecture and local knowledge.
- `client/myna-cli/AGENTS.md` - The `myna` command line, which runs the core in-process, and its public `--json` contract.
- `server/AGENTS.md` - Python server, inference, packaging, and benchmark knowledge.
- `e2e-tests/AGENTS.md` - How the desktop end-to-end suites run and the rules for writing them.
- `docs/AGENTS.md` - Scope and maintenance rules for human test documentation.
- `myna-config-deb/AGENTS.md` - Deb packaging, version scheme, and sbuild constraints for Myna Settings.
