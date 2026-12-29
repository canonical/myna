# Preface

Read before checking an edit, reporting a change as done, or handing a commit to a landing batch. It says which check answers which question, what done means, and the traps that cost days.

Read the top-level `.kb/agents.md` file before continuing below.


# Overview

Check an edit in about a minute, on the lab host (`MYNA_LAB_HOST=chug`), and run the slow things once, on the finished change:

| Question | Run | Takes |
|---|---|---|
| Does the logic work? | `make test-client-hermetic TEST='--workspace --test <file>'`, `make test-server TEST='<pytest args>'` | seconds once built |
| Does Settings show or do it? | `dev/lab/check.sh --steps FILE` (driver steps, GNOME, Plasma and Xfce at once) | ~30 s |
| Does the captions window, HUD or a desktop draw it? | `dev/lab/check.sh --bin NAME --probe FILE` | 30-60 s |
| Is a suite's new or failing step right? | the same steps through `--steps`, never the suite | ~1 min |
| Does the e2e harness still hold? | `make test-e2e-tools` (also for any `.github/workflows/` edit: tests read them) | seconds |
| Will CI's static battery pass? | `make check` in Workshop (CI's shellcheck, ruff, xgettext; the host's differ) | minutes |
| Is it ready to land? | the touched suite once, `make preflight`, then a landing batch | 10+ min |

Before anything over two minutes, say what it answers that a row above cannot. When the lab cannot do something, extend it (`dev/lab/probes/`, `desktop-lib.sh`); never fall back to a hand-made VM, a snap or deb build, or a suite to see whether an edit works. Lab details: `dev/README.md`.


# Important

## Done

- Done is `make check` plus `make test-<component>` green for every touched component, and `make coverage-gate` when logic was added or moved. `make preflight` is the merge bar. Report a red gate as red, with its output.
- Red then green: a fix starts from a user-level reproduction turned into a failing test; watch it fail for the right reason before the fix.
- Fix the code, not the gate: never silence a lint, skip a test, lower a threshold or widen an allowlist to pass. A wrong gate changes in its own commit, with the reason.
- Regenerate, never hand-edit, generated files. `.pot` files come from `make i18n` in Workshop; the host's gettext 1.0 adds `rust-format` flags and drops `c-format` ones, so a host-made template fails `i18n-check`.
- A lane's "lint ok" is not the batch's: whoever assembles a batch reruns `make check` and `make test-e2e-tools` on the assembled tree before pushing. Batch 15 restarted its matrix three times on a ruff error, a stale workflow regex and an SC2015 the host shellcheck missed.

## Tests that tell the truth

- Wait for state, never for time. A click goes where a widget has stayed for 0.2 s (the driver re-reads its position), a dictation stops when the clip has played, a refresh waits for snapd to settle. A fixed sleep is only right where it measures product time (speech length) or is a negative control.
- A test VM holds auto-refresh (`snap refresh --hold` in `wait_snapd_idle`); otherwise an edge publish mid-run refuses the next install.
- A starved guest loses audio and focus: `run-suite.sh` reports steal and kswapd per failure (`note: guest starved`) and reruns lost capture once. Read that line before calling a red a product bug, and keep chug's load under about 16 when a clean result matters.
- A desktop crash is evidence, not noise: e2e VMs keep a core and `coredumpctl info` for any gnome-shell crash under `out/cores/`. Tolerate an upstream crash only by its exact signature (`shell_crashes_unexplained`), never by name.
- Gated tests opt in by an explicit variable (`MYNA_CONFIG_GTK_TESTS`, `MYNA_DBUS_TESTS`, `MYNA_IBUS_TESTS`, ...), report when skipped, and fail, naming the service, when the gate is set and the service is gone. `dev/gated-tests.sh` sets each gate only once its service answers.
- Stand up what the product selects (a virtual source it does not discard) and drive real input (uinput, AT-SPI, `xdotool` under Xvfb); a direct handler call proves nothing about focus or event delivery. Reproduce thread-count flakes with `taskset -c 0-3` (CI has 4 threads).
- On the host, GTK suites run only through `dev/headless-gtk.sh` (`--x11`, `--wayland`), never bare `xvfb-run`, which paints on the live desktop.
- `0/0 changed coverable lines` is unmeasured, not passed: `cargo-llvm-cov` drops paths with `tests/`, `examples/` or `benches/`. Delete unreachable code rather than test it.
- When test strength is in doubt (an escaped bug, a state machine, a threshold), run scoped mutation testing once per batch: `make mutate-client MUTATE='-p <crate> -f <file>'`, `make mutate-server MUTATE='<glob>*'`.
- Spread, e2e and Testflinger fail on any `snap.myna*` AppArmor denial; allowlist only a proven external denial, with evidence, judged on a fresh VM.

## Where things run

- Every test run, build and VM goes to the lab host, never the laptop. Server tests run in a full git clone there, never a copied tree, and a gated lane needs fcitx5, ibus and PipeWire installed once (`dev/gated-tests.sh` fails without them on purpose).
- Real hardware runs only in Testflinger; everything else uses virtual sources and the fake backend snap.
- A lab platform with one machine runs one suite per dispatch: `suites="accuracy latency"` submits two Testflinger jobs and the second is refused ("no agent can take a job ... =reserve") while the first holds the machine, so its job fails with no artifacts. Dispatch the suites one after another, and never two runs of `testflinger.yml` for the same platform at once.
- Before a release that touches the gpu-nvidia engines or the HUD, run `tests/testflinger/gpu-denials.sh whisper` and `... parakeet` by hand on a host with an NVIDIA card, its driver and a live Wayland session (chug's RTX 3050). It restarts the engine's server and the HUD inside the journal window, dictates through a virtual mic and fails on a CPU fallback, a down HUD, nothing typed or an NVIDIA denial that is not allowlisted. Parakeet fp32 needs 3.5 GB of free video memory. No lab job runs it: the lab's NVIDIA queue image has no driver and no session, and a nightly cannot be proven without a Testflinger submission.
