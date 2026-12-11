#!/bin/bash
# Train myna-disfluency-en from scratch, on the test box, never the laptop.
#
#   dev/tagger/run.sh <work dir> <eval dir> <name>
#
# <eval dir> holds the sets kept out of training and scored after it:
# self-repair-en.md (text-snap/evals/self-repair/) and the tidy and
# clean corpora (*.jsonl).
# Each stage writes into <work dir> and is skipped when its output is
# there: data/ (sources.py), gen-<name>/ (gen.py), ckpt-<name>/ (train.py),
# model-<name>/ (export.py). Everything runs under a memory cap
# (TAGGER_MEM, default 24G) in its own scope. Nothing is uploaded.

set -euo pipefail

work=$(realpath "$1")
evals=$(realpath "$2")
name=$3
here=$(cd "$(dirname "$0")" && pwd)
mem=${TAGGER_MEM:-24G}
cd "$here"
uv sync --frozen --quiet
py="$here/.venv/bin/python"
capped() { systemd-run --user --scope --quiet -p MemoryMax="$mem" -p MemorySwapMax=0 nice "$@"; }

mkdir -p "$work"
[ -f "$work/data/SOURCES.json" ] || capped "$py" sources.py "$work/data"
holdout=()
for f in "$evals"/self-repair-*.md "$evals"/*.jsonl; do holdout+=(--holdout "$f"); done
[ -f "$work/gen-$name/dev.jsonl" ] || capped "$py" gen.py "$work/data" "$work/gen-$name" "${holdout[@]}" \
    ${TAGGER_EXAMPLES:+--train "$TAGGER_EXAMPLES"} | tee "$work/gen-$name.log"
[ -f "$work/ckpt-$name/config.json" ] || capped "$py" train.py "$work/data/base" "$work/gen-$name" "$work/ckpt-$name" \
    ${TAGGER_EPOCHS:+--epochs "$TAGGER_EPOCHS"} ${TAGGER_LR:+--lr "$TAGGER_LR"} | tee "$work/train-$name.log"
[ -f "$work/model-$name/tagger.onnx" ] || capped "$py" export.py "$work/ckpt-$name" "$work/model-$name"

