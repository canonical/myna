# Preface

The public contract of the `myna` command line: what `--json` prints, the error shape, exit codes and the stability promise. Read before changing any subcommand's output, or adding a subcommand. Decision 7 in `.kb/packaging-agnostic-core.md` makes this, with the provider wire protocols, the only public contract; Rust crates and D-Bus stay internal.

Read the top-level `.kb/agents.md` file before continuing below.


# Overview

Every subcommand takes `--json` and then prints exactly one JSON object on stdout, newline-terminated, and nothing else there. Human text goes to stdout without `--json`; diagnostics always go to stderr.

```json
{"schema_version": 1, "command": "config.get", "...": "fields of the command"}
```

On failure with `--json` stdout carries the same envelope with an `error` object instead of the fields, and the exit status is non-zero:

```json
{"schema_version": 1, "command": "config", "error": {"code": "unknown_key", "message": "no such key: x"}}
```

Exit status: 0 success, 1 the command ran and failed, 2 usage (unknown command or option, missing argument). `myna status` is 0 when the daemon is not running: that is an answer.


# Important

- **`schema_version`** is an integer for the whole CLI. Adding a field or a subcommand does not bump it; removing or renaming a field, or changing a type or meaning, does, and the old shape is not kept. Readers ignore unknown fields.
- **`command`** is the subcommand, dotted with its verb where it has several (`config.get`).
- **`error.code`** is a stable snake_case token; `message` is for people and may change. Codes: `usage`, `no_schema`, `unknown_key`, `bad_value`, `not_writable`, `daemon_unreachable`, `no_audio`, `unknown_setup`, `unreadable`, `no_decoder`, `no_provider`, `transcription_failed`, `no_diarization`, `bad_input`.
- Provider ids are the neutral `PROVIDER_ID` of the descriptor, never a snap name.
- Human output is not a contract.
- New subcommands (`dictate`, `captions`, `speak`) are a module under `src/cmd/`, a `USAGE` const and a row in `COMMANDS` in `main.rs`; they document their fields here.


# Commands

- `config list` - `keys`: array of entries.
- `config get|set|reset <key>` - `entry`: `{key, value, type, default, set}`. `value` and `default` are JSON strings, booleans, numbers, or arrays for `as` and tuples; `type` is the GVariant type string; `set` is true when the user stored a value. `config reset --all` returns `reset`: the keys.
- `status` - `daemon`: `{reachable, state, status_message, activation, last_error, backend_warning, packaging}` when reachable (`packaging` is the daemon's `Packaging` object or null), else `{reachable: false, error}`; `providers`: as `models`; `store`: `{path}`.
- `toggle [setup-id]` - `toggled` (true) and `setup` (string or null).
- `devices` - `devices`: array of `{node_name, label}`; `node_name` is what capture targets.
- `models` - `search`: the directories searched; `models`: array of `{id, role, socket}` with role one of `speech`, `text`, `voice`, `diarization`.
- `transcribe <file> [--setup <id>] [--diarize] [--language <code>]` - `file`; `setup` (id or null when none is in use); `language` (what the speech model heard, else the one asked for or set; string or null); `audio_seconds`; `elapsed_seconds` and `speech_seconds` (wall time, the latter to the speech result); `speech_provider` (neutral id); `speakers` (number of voices when labelled, else null); `text` (the transcript after the setup's steps, speaker-labelled when `speakers` is at least 2); `processing`. Plain output is `text` and a newline. `unknown_setup`, `unreadable` (not a file, or no sound in it), `no_decoder` (GStreamer's tools missing), `no_provider` (no speech provider, or several with none chosen), `transcription_failed`, and with `--diarize` only `no_diarization` (no diarization provider, no word times, or the provider failed; a setup with speaker labels on goes without and says so on stderr).
- `process [--setup <id>] [--language <code>]` - reads stdin; `setup`, `language`, `text` (after the steps), `processing`. Plain output is `text` and a newline. `unknown_setup`, `bad_input`.
- `processing` (both) - `steps`: array of `{task, model, ms, skipped}` for each model asked (never its input or output); `skipped`: a step went without a model that could run it; `silent`: a step's provider did not answer; `missing`: array of `{task, component}` for steps whose component is not installed. A step that cannot run passes its text on, so the command still succeeds.
