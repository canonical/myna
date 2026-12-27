# Preface

Read when adding, recording, or running an eval of a text plugin (a `text.*` step such as spoken punctuation).

Read the top-level `.kb/agents.md` file before continuing below.


# Overview

An eval is one Markdown file beside the plugin, `text-snap/evals/<plugin>/<set>.md`: a `setup` block (task, model id, language, step options, synthetic generator table) and 50 fenced `case` blocks (`id`, `tags`, `options`, `prompt`, `golden`). The runner plays recorded audio through each speech model, sends the transcript to `myna-text` over its Unix socket with the case's options, and scores the output against `golden`.

Cases tagged `itn` (where `golden` depends on speech-model number/time/date formatting) are scored separately: the runner reports non-`itn` cases (the step's own metric), `itn` cases, and all cases (exact matches, summed character edit distance, CER), alongside the raw speech-model baseline. A trailing full stop after a word that `golden` omits is not penalized.


# Important

- Audio lives per voice outside git at `$MYNA_EVAL_AUDIO/<set>/<voice>/NN.wav` (default `~/.cache/myna/evals`, 16 kHz mono S16LE).
- Run evals on the test box (`chug`), `nice`d, using the server venv (`PYTHONPATH=server/src server/.venv/bin/python dev/plugin_eval.py ...`; see module docstring). Build the provider from the tree (`cargo build --release -p myna-text`) and pass `--text-bin target/release/myna-text --text-models client/myna-text/data/builtin` so it runs on a private socket; `--text-socket` targets an already-running daemon.
- Speech sockets default to `/var/snap/myna-<engine>/common/share/provider/myna.sock`. Transcripts cache beside the audio by WAV hash, so rescoring after table edits skips decoding.
- Use `--drop-group G` to measure regressions without group `G`. Use `--oracle` to bypass audio and validate goldens against the step directly (excludes `itn` and command-free cases; all 34 testable cases pass on `spoken-punctuation-en-GB`).
- Goldens must not rely on capitalization a speaker cannot convey: the first word inside a quote or bracket is lowercase unless a name or "I". A word after a spoken comma, semicolon, or colon is lowercased when the speech model ended a sentence at the command (including proper nouns; there is no lexicon).
- Cases tagged `false-friend` and `literal` are read straight through without a pause.
- `dev/plugin_eval_record.py` records a voice (`--list`, `--redo ID`); `dev/plugin_eval_synth.py` generates espeak-ng `en-gb-x-rp` audio. Synthetic scores validate the runner, never a real speaker; label them accordingly.
- A new plugin needs only a file in the same format; nothing in the runner hardcodes punctuation outside the `setup` block.
- To eval a speech model whose component is installed but not currently served, run `myna.server` from the tree on a private socket using a matching minor-version Python with the snap's `site-packages` (and `gpu-nvidia` component's `site-packages` for CUDA) on `PYTHONPATH`, rather than reconfiguring the installed snap.
  The snap's own `python3` is a dangling symlink outside confinement; large-v3-turbo on a private socket, from the tree's root (verified 2026-12-11):

  ```sh
  S=/snap/myna-whisper/current; C=/snap/myna-whisper/components/<revision>
  LD_LIBRARY_PATH=$(echo $C/gpu-nvidia/site-packages/nvidia/*/lib | tr ' ' :) \
  PYTHONPATH=server/src:$S/lib/python3.12/site-packages:$C/gpu-nvidia/site-packages \
  nice $(uv python find 3.12) -m myna.server --socket /tmp/turbo.sock \
    --model $C/model-large-v3-turbo --device cuda --compute-type float16 \
    --no-batch-condition-on-previous-text --batch-vad-filter
  ```
- Transcripts are cached in `.transcripts-<system>.json` beside the audio: delete it after changing a speech adapter.
- FunASR's low spoken-punctuation score (9/43 streaming on a real voice, 2026-12-11) is recognition, not the decoder prompt: SenseVoice garbles or drops the command word in 18 of the 34 misses ("semi call", "Quemark"), and most of the rest were said without the pause the command rule needs. `textnorm=woitn` writes no marks at all, so no command stands alone and it scores 0/43; batch and streaming differ by one case. Keep `withitn`.


The number, address and emoji rules are text only too: `text-snap/evals/format/<rule>-en.md` (`prompt` and `golden`, no audio), run by `cargo test -p myna-text format::cases`, which also parses them for `dev/plugin_eval.py`. A wrong conversion found by hand becomes a case first.

The spoken-punctuation tables of the nine languages besides English have text-only sets, `text-snap/evals/punctuation/spoken-punctuation-<tag>.md` (what a speech model would write, what the table must type; no audio), run with every row of every table by `cargo test -p myna-text commands::cases`. They pin what a draft table does today, for its first native reader to correct.

Script conversion (`text.script`, OpenCC through opencc-jieba-rs) is text only: `text-snap/evals/script/script-zh.md`, run by `cargo test -p myna-text opencc`. Known limits of the dictionaries, kept as `known-miss` cases (the test fails when one starts to pass, so the tag goes): a surname that has a character of its own (范 stays 范, but the converter writes 範), 鍾馗 to Simplified gives the variant 锺馗, 預設 gives 预设 and not 默认, 優格 stays 优格 and not 酸奶, and Japanese kanji in Chinese text are converted to Simplified (日本語 to 日本语). 「」 corner quotes are kept in both directions.

Self-repairs are text only (`text-snap/evals/self-repair/`, `dev/repair_eval.py`, no audio): `golden` is `prompt` without the span taken back, `literal` cases use the cue words as plain speech, and deleted words are scored, precision first. `self-repair-en-heldout.md` is the second set a candidate is read on: nothing is tuned on it.


# Architecture

`dev/plugin_eval.py` owns parsing, scoring, the `myna-text-v1` client (`client/myna-graphs/src/text_wire.rs`), and the speech client (`myna.testbed.Harness` over `WsUnixClient`). The recorder and synthesizer import it. Tests: `server/tests/test_plugin_eval.py`.
