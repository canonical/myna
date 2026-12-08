# Preface

Read when adding, recording, or running an eval of a text plugin (a `text.*` step such as spoken punctuation).

Read the top-level `.kb/agents.md` file before continuing below.


# Overview

An eval is one Markdown file beside the plugin, `text-snap/evals/<plugin>/<set>.md`: a `setup` block (task, model id, language, step options, synthetic generator table) and 50 fenced `case` blocks (`id`, `tags`, `options`, `prompt`, `golden`). The runner plays recorded audio through each speech model, sends the transcript to `myna-text` over its Unix socket with the case's options, and scores the output against `golden`.

Cases tagged `itn` (where `golden` depends on speech-model number/time/date formatting) are scored separately: the runner reports non-`itn` cases (the step's own metric), `itn` cases, and all cases (exact matches, summed character edit distance, CER), alongside the raw speech-model baseline. A trailing full stop after a word that `golden` omits is not penalized.


# Important

- Audio lives per voice outside git at `$MYNA_EVAL_AUDIO/<set>/<voice>/NN.wav` (default `~/.cache/myna/evals`, 16 kHz mono S16LE).
- Run evals on the test box (`chug`), `nice`d, using the server venv (`PYTHONPATH=server/src server/.venv/bin/python dev/plugin_eval.py ...`; see module docstring). Build the provider from the tree (`cargo build --release -p myna-text`) and pass `--text-bin target/release/myna-text --text-models text-snap/builtin` so it runs on a private socket; `--text-socket` targets an already-running daemon.
- Speech sockets default to `/var/snap/myna-<engine>/common/share/provider/myna.sock`. Transcripts cache beside the audio by WAV hash, so rescoring after table edits skips decoding.
- Use `--drop-group G` to measure regressions without group `G`. Use `--oracle` to bypass audio and validate goldens against the step directly (excludes `itn` and command-free cases; all 34 testable cases pass on `spoken-punctuation-en-GB`).
- Goldens must not rely on capitalization a speaker cannot convey: the first word inside a quote or bracket is lowercase unless a name or "I". A word after a spoken comma, semicolon, or colon is lowercased when the speech model ended a sentence at the command (including proper nouns; there is no lexicon).
- Cases tagged `false-friend` and `literal` are read straight through without a pause.
- `dev/plugin_eval_record.py` records a voice (`--list`, `--redo ID`); `dev/plugin_eval_synth.py` generates espeak-ng `en-gb-x-rp` audio. Synthetic scores validate the runner, never a real speaker; label them accordingly.
- A new plugin needs only a file in the same format; nothing in the runner hardcodes punctuation outside the `setup` block.
- To eval a speech model whose component is installed but not currently served, run `myna.server` from the tree on a private socket using a matching minor-version Python with the snap's `site-packages` (and `gpu-nvidia` component's `site-packages` for CUDA) on `PYTHONPATH`, rather than reconfiguring the installed snap.


# Architecture

`dev/plugin_eval.py` owns parsing, scoring, the `myna-text-v1` client (`client/myna-core/src/text_wire.rs`), and the speech client (`myna.testbed.Harness` over `WsUnixClient`). The recorder and synthesizer import it. Tests: `server/tests/test_plugin_eval.py`.
