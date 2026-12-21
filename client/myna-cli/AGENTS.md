# Preface

The `myna` command line: one binary over the core crates, with no GTK.

Read the top-level `.kb/agents.md` file before continuing below.


# Overview

`myna <command>` composes the core crates in-process (settings store, provider discovery, `myna-audio`) and talks to the daemon only for `status` and `toggle` (and to refuse `dictate` while the daemon dictates). `dictate` drives `myna-providers`' `DesktopController` (the daemon's own, no `myna-desktop` link) with a one-shot trigger, a stdout or IBus injector and a stderr indicator, so the commit coalescing, held text and focus rules are the daemon's, not a copy; `captions` and `speak` use the orchestrator's streaming session and the voice provider client. The snap's `myna.config`, `myna.status` and `myna.toggle` call it. `transcribe` decodes a file with `myna-audio`, streams it to the speech provider over IE115, optionally labels speakers and runs the setup's graph through `myna-providers`; `process` runs stdin through the same graph; neither needs the daemon or a session bus. `myna testbed` is the older driver of a provider from WAV clips, a corpus or the microphone, kept because `dev/exercise.sh`, the confined e2e and the benchmarks run it.


# Important

- Output is a contract: read `.kb/cli-contract.md` before touching any report, and document new fields there.
- `client/deny.toml` stays strictly offline; the CLI adds no network crate.
- A subcommand is `src/cmd/<name>.rs` with `USAGE` and `async fn run(&mut Args) -> Outcome`, plus a row in `COMMANDS` (`src/main.rs`). Parsing, the envelope and exit codes live in `src/cli.rs`.
- `tests/transcribe.rs` drives `transcribe` and `process` against fake speech, diarization and text providers (the decoding ones run under `MYNA_GST_TESTS`).
- Tests are in `tests/cli.rs` (private store, provider directory and session bus per test; `devices` runs under `MYNA_PIPEWIRE_TESTS`), `tests/live.rs` (`dictate`, `captions` and `speak` against a fake speech backend and voice provider; the microphone cases need `MYNA_PIPEWIRE_TESTS`, the `--inject` case also `MYNA_IBUS_TESTS`) and `tests/snap_wrappers.rs` (the snap scripts as shipped).


# Documents

- `.kb/cli-contract.md` - The public `--json` contract, error codes and exit statuses.
