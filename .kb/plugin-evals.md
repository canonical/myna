# Preface

Read this document when adding, recording or running an eval of a text plugin (a `text.*` step such as spoken punctuation).

Read the top-level `.kb/agents.md` file before continuing below.

# Overview

An eval is one markdown file beside the plugin, `text-snap/evals/<plugin>/<set>.md`: a `setup` block (task, model id, language, the step options each case names, the table the synthetic generator reads) and 50 fenced `case` blocks (`id`, `tags`, `options`, `prompt`, `golden`). A person reads each `prompt` aloud; the runner plays the audio through every speech model, sends the transcript to the real `myna-text` provider over its socket with the case's options, and scores the typed text against `golden`.

Cases tagged `itn` (the golden depends on how the speech model writes numbers, times and dates) are scored apart: the runner prints the step cases without them, the `itn` cases, and all cases, each with exact, distance and CER. The step's own number is the first.

Per case: exact match and character edit distance. Per speech model: exact matches, summed distance and CER (distance over golden length), plus the same two for the speech model's raw text with no step, so the step's contribution is visible. A closing full stop that the golden lacks after a word is not held against the step.

# Important

- Audio is per voice and lives outside git: `$MYNA_EVAL_AUDIO` (default `~/.cache/myna/evals`) `/<set>/<voice>/NN.wav`, 16 kHz mono 16-bit. Charles' set is voice `charles`. Copy it to chug with `rsync -a ~/.cache/myna/evals/ 192.168.1.101:.cache/myna/evals/`.
- Run the runner on chug, never the laptop, `nice`d, with the server venv (`PYTHONPATH=server/src ~/Projects/myna-processing-graph/server/.venv/bin/python dev/plugin_eval.py ...`; the module docstring has the full command). Build the provider from the tree: `cargo build --release -p myna-text`, then `--text-bin target/release/myna-text --text-models text-snap/builtin`; the runner starts it on a private socket. `--text-socket` uses a running one (the installed snap may be older than the tree).
- Speech sockets are the snaps' `/var/snap/myna-<engine>/common/share/provider/myna.sock`. Transcripts are cached beside the audio by WAV hash, so editing the tables and rescoring costs no decoding.
- A regression is shown with `--drop-group G` (tables without group G; also leaves it out of the default list). `--oracle` skips audio and feeds each prompt as a speech model that marks every beat would write it; it validates the goldens against the step. Cases tagged `itn` and cases without a command are left out of it.
- Goldens cannot depend on a capital the speaker cannot say: the first word inside a quote or bracket is lowercase unless it is a name or "I" (19, 22, 29 were changed for this on 2026-12-05). A word after a spoken comma, semicolon or colon is lowercased by the engine when the model ended a sentence at the command, and so is a proper noun there (no lexicon).
- `dev/plugin_eval_record.py` records the set (`--list`, `--redo ID`); `dev/plugin_eval_synth.py` makes robot audio with espeak-ng `en-gb-x-rp`. Synthetic scores prove the runner, never a speaker. Label them so.
- Cases tagged `false-friend` and `literal` are read straight through, with no beat.
- A new plugin gets a file in the same format; nothing in the runner names punctuation beyond the `setup` block.
- A model whose component is installed but not served (Whisper large-v3-turbo on chug, 2026-12-05) runs from the tree's server on a private socket, not by reconfiguring the snap. The snap's own `bin/python3` is a dangling symlink outside confinement, so borrow its libraries with a uv Python of the same minor version:
  `PYTHONPATH=server/src:/snap/myna-whisper/current/lib/python3.12/site-packages ~/.local/share/uv/python/cpython-3.12.13-linux-x86_64-gnu/bin/python3 -m myna.server --socket run/turbo.sock --adapter whisper --model /snap/myna-whisper/components/<rev>/model-large-v3-turbo (no `current` link for components; `ls /snap/myna-whisper/components/`) --device cuda --compute-type float16 --preload`
  (CUDA libraries come from the `gpu-nvidia` component's `site-packages` when the host has none: add it to `PYTHONPATH`), then point the runner at `run/turbo.sock`. Scores of every model on Charles' voice: `~/myna-processing-graphs/evals/results-charles-2026-12-05.md` (turbo best, 28/43).

# Architecture

`dev/plugin_eval.py` holds parse, scoring, the provider client (`myna-text-v1`, one JSON line per call, see `client/myna-core/src/text_wire.rs`) and the speech client (`myna.testbed.Harness` over `WsUnixClient`, the same path as `dev/transcribe.py`). The recorder and the synthesizer import it. Tests: `server/tests/test_plugin_eval.py`.

## Oracle

With `--oracle` on `spoken-punctuation-en-GB`, all 34 testable cases pass (the engine keeps a closer's full stop, carries a capital through a glued closer and glues an opener to an opener).
