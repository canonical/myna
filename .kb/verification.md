# Preface

Read before reporting any code change as done. Defines the merge gates, test discipline, and coverage rules.

Read the top-level `.kb/agents.md` file before continuing below.


# Overview

`Makefile` is the single source of truth for CI gates. `make preflight` runs `check` (static gates), then `test-client-hermetic` (plain, since coverage builds leave out `dev_lab` code and its tests), `coverage-gate` (the client and server suites, instrumented, and the patch-coverage gate) beside `test-extension`, then `test-noble` - the exact merge bar, each suite once. `make test` runs all the suites plain. `make coverage` adds human-readable reports (HTML, lcov, dead-code digest, GJS coverage). Outside the merge bar: `spread-*` (confined e2e), `e2e` (AT-SPI on GNOME/Xubuntu/Kubuntu VMs via `E2E_DESKTOP`), and `testflinger` (lab hardware FLEURS accuracy on noble, the AMD NPU engine on XDNA2 noble, capture continuity on resolute). Everything runs inside Workshop so local green matches CI green.

Component targets follow `<verb>-<component>` (`fmt`, `lint`, `test`, `cov`, `mutate`, `build` over `client`, `server`, `extension`, plus sub-suites like `test-client-gated`). Run `make help` for the full list.


# Important

- **Required gates** - Run `make check` and `make test-<component>` for every touched component before calling a change done (report red gates as red with output); run `make preflight` before proposing a merge. Scope iteration with `make test-client-hermetic TEST='--workspace --test <file>'` (avoid `-p <crate>`, which rebuilds shared deps with different feature sets) or `make test-server TEST='<pytest args>'`.
- **Fix the code, not the gate** - Never silence a lint, skip a test, lower a threshold, or widen an allowlist to pass; change a wrong gate in its own commit with rationale.
- **Patch coverage** - `make coverage-gate` enforces 80% of changed coverable lines (5-line floor) against `COV_BASE` (default `origin/main`). Run it whenever adding or moving logic, and check `make coverage`'s dead-code digest. Delete genuinely unreachable code (test callers do not count); close measurement gaps by instrumenting or testing reached code.
- **Zero-line coverage trap** - `0/0 changed coverable lines` means unmeasured, not passed. `cargo-llvm-cov` ignores paths containing `tests/`, `examples/`, or `benches/` (including `#[path = "../build/x.rs"]` inside an integration test). Share build-script code via `include!(concat!(env!("CARGO_MANIFEST_DIR"), "/build/x.rs"))` and verify it appears in `client/target/coverage/rust.lcov`.
- **Explicit env gates** - Tests needing a display or service must gate on an explicit variable (`MYNA_CONFIG_GTK_TESTS`, `MYNA_HUD_GTK_TESTS`, `MYNA_DBUS_TESTS`, `MYNA_IBUS_TESTS`, etc.) and report when skipped. Never skip on environment probing alone. With the gate set, an unreachable service must fail naming the service, never skip. `dev/gated-tests.sh` sets each gate only after its service responds and fails if one dies.
- **Harness fidelity and thread isolation** - Stand up what the product actually selects (e.g. a virtual source `map_input_device` does not discard) and self-check it. Reproduce concurrency/thread-count flakes with `taskset -c 0-3` (CI runs 4 threads).
- **Real UI and user-level proof** - Do not stop at direct handler probes that bypass focus/event delivery. Assert real preconditions (focus, grabs), run `make test-noble`, and drive real input (`xdotool` under Xvfb, uinput on a live session). Verify features end-to-end on an installed snap + deb across every UI option, measuring user-visible tail metrics (max freeze, p90, words lost), not medians.
- **Headless GTK suites** - GTK suites run on both Xvfb and headless mutter via `dev/headless-gtk.sh` (`ui-check` and `cov` loop over `--x11` and `--wayland`). On the host run them only through it, never bare `xvfb-run` (which leaves `WAYLAND_DISPLAY` set so GTK paints on the live desktop): `cd client && MYNA_CONFIG_GTK_TESTS=1 GIO_USE_VFS=local ../dev/headless-gtk.sh --wayland cargo test -p myna-config --lib -- --test-threads=1`.
- **No physical hardware required** - Integration suites use virtual sources/devices (null-sink, `pw-loopback`, fake backend snap); real hardware runs only in Testflinger.
- **Test design and pruning** - Prefer functional tests through supported interfaces with fake externals for deterministic faults, plus a smaller real-adapter suite for fidelity. Before removing implementation-coupled tests, preserve their behavioral, protocol, security, cancellation, and recovery guarantees in the functional suite (verified with production-only coverage and scoped mutation testing).
- **Red then green** - Write the failing test first and watch it fail for the right reason, implement minimally, then refactor. Bug fixes start with a user-level E2E reproducer turned into a failing test.
- **Scoped mutation testing** - Use when test strength is in doubt (escaped bugs, new state machines, protocol paths, thresholds): `make mutate-client MUTATE='-p <crate> -f <file>'` or `make mutate-server MUTATE='<module glob>*'`. Resolve every surviving mutant. `mutate-client` runs under `dev/gated-tests.sh` + Xvfb with UI gates set. Because `cargo-mutants` runs bare `cargo test`, serial suites must self-serialize (`exclusive()`) and tests reading outside `client/` must resolve via `MYNA_REPO_ROOT` (falling back to two levels above manifest).
- **Manual coverage** - Instrument manual runs with `cargo llvm-cov run --no-report --bin <name> -- ...` (`client/`) or `coverage run --parallel-mode --context=usecase:manual -m myna.server ...` (`server/`), then regenerate merged exports as in `dev/exercise.sh`.
- **AppArmor denial gate** - Spread, e2e, and Testflinger fail on any `snap.myna*` AppArmor denial (`tests/lib/apparmor_denials.py`). Fix the root cause; allowlist only proven harmless external denials with evidence, and remove entries once fixed. Judge on a fresh VM, not a workstation's `journalctl -b`.
- **Generated files** - Regenerate, never hand-edit (`make i18n` for translation templates, targets for corpora/coverage).
