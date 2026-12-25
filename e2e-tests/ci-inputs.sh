#!/usr/bin/env bash
# Fetch what the suites need that the tree does not build, and print the
# variables run-suite.sh reads, one VAR=PATH per line (e2e.yml appends them to
# GITHUB_ENV; locally, `set -a; . <(e2e-tests/ci-inputs.sh ...)`):
#
#   [INPUTS="funasr nemotron zh"] e2e-tests/ci-inputs.sh CHANNEL OUT_DIR [MYNA_TEXT_SNAP]
#
# INPUTS names the groups to fetch and print, default all three: a shard
# whose suites need one (tools/shard_inputs.py) takes just that, so it does
# not download the 767 MB nemotron component for suites that never use it.
#
# From the store's CHANNEL: myna-funasr, myna-nemotron and myna-translation
# with the components the suites sideload. OUT_DIR/zh holds what the Chinese
# captions suites want: the translation snap, MYNA_TEXT_SNAP and zh.wav, the
# first four FLEURS Mandarin clips of at least 5 s (CC-BY-4.0) end to end. A
# zh.wav already there is kept, and so is every snap and component already in
# OUT_DIR: e2e.yml fetches them once in the `store-inputs` job and the shards
# take them from its artifact, then run this to print the variables. Without
# MYNA_TEXT_SNAP the zh/ directory lacks myna-text.snap.
set -euo pipefail

REPO=$(cd "$(dirname "$0")/.." && pwd)
channel=$1
mkdir -p "$2/zh"
out=$(cd "$2" && pwd)
text=${3:+$(realpath "$3")}

# store DIR SNAP COMPONENT...: DIR/SNAP.snap and DIR/SNAP+COMPONENT.comp.
store() {
    local dir=$1 snap=$2 spec c f try
    shift 2
    [ ! -s "$dir/$snap.snap" ] || return 0
    spec=$snap
    for c in "$@"; do spec=$spec+$c; done
    # A download that goes quiet is cut at 240 s and tried again: run
    # 51085244480's store-inputs sat 25 minutes in this step, and every
    # shard waits for the job. The store drops a download now and then ("server closed idle
    # connection"), and every shard fetches these.
    for try in 1 2 3 4; do
        rm -rf "$out/tmp"; mkdir -p "$out/tmp"
        timeout 240 snap download "$spec" --channel="$channel" --target-directory="$out/tmp" >&2 && break
        [ "$try" -lt 4 ] || return 1
        sleep 15
    done
    mv "$out"/tmp/"$snap"_*.snap "$dir/$snap.snap"
    for c in "$@"; do
        f=("$out/tmp/$snap+$c"_*.comp)
        mv "${f[0]}" "$dir/$snap+$c.comp"
    done
    rm -rf "$out/tmp"
}

want() { case " ${INPUTS-funasr nemotron zh} " in *" $1 "*) return 0 ;; *) return 1 ;; esac; }

if want funasr; then store "$out" myna-funasr model-sensevoice; fi
if want nemotron; then store "$out" myna-nemotron model-nemotron-en; fi
if want zh; then store "$out/zh" myna-translation model-translate-en-es model-translate-zh-hans-en; fi
[ -z "$text" ] || ! want zh || cp "$text" "$out/zh/myna-text.snap"

if want zh && [ ! -s "$out/zh/zh.wav" ]; then
    corpus=$out/corpus
    timeout 300 uv run --frozen --project "$REPO/server" --with 'huggingface_hub>=0.24' --with soundfile \
        python -m myna.benchmarker download-corpus-zh -n 4 --out "$corpus" --cache "$corpus/cache" >&2
    # The manifest names the clips in the order the split holds them.
    jq -r --arg dir "$corpus" '.clips[] | "file '\''\($dir)/\(.path)'\''"' "$corpus/manifest.json" > "$corpus/clips.txt"
    ffmpeg -nostdin -loglevel error -y -f concat -safe 0 -i "$corpus/clips.txt" -ar 16000 -ac 1 "$out/zh/zh.wav"
    rm -rf "$corpus"
fi

for s in funasr nemotron; do
    want "$s" || continue
    S=$(echo "$s" | tr '[:lower:]' '[:upper:]')
    case $s in funasr) c=model-sensevoice ;; nemotron) c=model-nemotron-en ;; esac
    echo "E2E_${S}_SNAP=$out/myna-$s.snap"
    echo "E2E_${S}_COMP=$out/myna-$s+$c.comp"
done
if want zh; then echo "E2E_ZH_DIR=$out/zh"; fi
