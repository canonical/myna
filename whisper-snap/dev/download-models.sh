#!/bin/bash
# Fetch Whisper weights into components/ so `snapcraft pack` can ship them as
# snap model components (see snapcraft.yaml `model-components` part and
# components/).
#
# Weights are CTranslate2 conversions of OpenAI Whisper (MIT), plus
# FastFlowLM's NPU conversion of large-v3-turbo (MIT) for the amd-npu engine,
# redistributable as components. Output dirs are gitignored; run this before
# packing.
#
#   ./dev/download-models.sh                          # every model this arch serves
#   ./dev/download-models.sh small                    # just one
#   MYNA_MODEL_SRC=~/path/to/models ./dev/download-models.sh small  # reuse a
#       # local copy (hardlinked in, no download) if it has model-<size>-ct2/
set -euo pipefail

snap_dir="$(cd "$(dirname "$0")/.." && pwd)"
repo_root="$(dirname "$snap_dir")"
dest="$snap_dir/components"
# shellcheck source-path=SCRIPTDIR/../.. source=dev/model-pin.sh
. "$repo_root/dev/model-pin.sh"

# Upstream revisions, pinned per size — see dev/model-pin.sh for why, and for
# what the UPSTREAM_REVISION stamp in each staged directory is doing. Repos
# are named explicitly because they are not all Systran: the large-v3-turbo
# CT2 conversion Systran never published comes from dropbox-dash.
declare -A REPOS=(
    [tiny]=Systran/faster-whisper-tiny
    [base]=Systran/faster-whisper-base
    [small]=Systran/faster-whisper-small
    [large-v3]=Systran/faster-whisper-large-v3
    [large-v3-turbo]=dropbox-dash/faster-whisper-large-v3-turbo
    [large-v3-turbo-npu]=FastFlowLM/Whisper-V3-Turbo-NPU2
)
declare -A REVISIONS=(
    [tiny]=d90ca5fe260221311c53c58e660288d3deb8d356
    [base]=ebe41f70d5b6dfa9166e2c581c45c9c0cfc57b66
    [small]=536b0662742c02347bc0e980a01041f333bce120
    [large-v3]=edaa852ec7e145841d8ffdb056a99866b5f0a478
    [large-v3-turbo]=0a363e9161cbc7ed1431c9597a8ceaf0c4f78fcf
    [large-v3-turbo-npu]=594eecd2d80b20cbb04ef0099162335d1dd1899a
)
# Models staged from some of their repo's files, as model-<name>/. The NPU
# repo also carries xclbins, which the runtime component ships instead:
# libwhisper_npu never reads the model directory's, and these are not the
# ones it was built with.
declare -A FILES=(
    [large-v3-turbo-npu]="config.json tokenizer.json tokenizer_config.json model.q4nx"
)

# Reuse an already-downloaded model tree if MYNA_MODEL_SRC points at one
# (expects $MYNA_MODEL_SRC/model-<size>-ct2/model.bin, or for the NPU model
# $MYNA_MODEL_SRC/model-large-v3-turbo-npu/, flat or in FastFlowLM's
# models/Whisper-V3-Turbo-NPU2/ layout). Otherwise `hf download --local-dir`
# fetches straight into the component directory: it keeps its own
# resume ledger under $out/.cache, but it does NOT dedup against HF_HOME, so
# MYNA_MODEL_SRC is the only thing that saves the bytes across checkouts.
src_root="${MYNA_MODEL_SRC:-}"

# The large models are GPU- or NPU-tier only, and those engines are amd64-only.
default="tiny base small"
if [ "$(dpkg --print-architecture)" = amd64 ]; then
    default="$default large-v3 large-v3-turbo large-v3-turbo-npu"
fi
models=("${@:-$default}")
# shellcheck disable=SC2128  # intentional word-split of the default set
read -r -a models <<<"${models[*]}"

for name in "${models[@]}"; do
    rev="${REVISIONS[$name]:-}"
    repo="${REPOS[$name]:-}"
    if [ -z "$rev" ] || [ -z "$repo" ]; then
        echo "error: no pinned revision for model-${name}" >&2
        exit 1
    fi

    read -r -a files <<<"${FILES[$name]:-}"
    if [ "${#files[@]}" -gt 0 ]; then
        out="$dest/model-${name}"
        marker="${files[-1]}"
        sources=("$src_root/model-${name}" "$src_root/model-${name}/models/${repo#*/}")
    else
        out="$dest/model-${name}-ct2"
        marker=model.bin
        sources=("$src_root/model-${name}-ct2")
    fi
    if [ -f "$out/$marker" ]; then
        if pin_is_current "$out" "$rev"; then
            echo "model-${name}: already present at $out — skipping"
            continue
        fi
        staged="$(pin_revision_of "$out")"
        echo "model-${name}: staged at ${staged:-an unpinned revision}, pin moved to ${rev:0:12} — restaging"
        rm -rf "$out"
    fi

    src=""
    if [ -n "$src_root" ]; then
        for candidate in "${sources[@]}"; do
            if [ -f "$candidate/$marker" ]; then
                src="$candidate"
                break
            fi
        done
    fi
    if [ -n "$src" ]; then
        pin_check_source "$src" "$rev" "$0"
        echo "model-${name}: reusing local copy at $src (no download)"
        mkdir -p "$out"
        if [ "${#files[@]}" -gt 0 ]; then
            for f in "${files[@]}"; do
                cp -l "$src/$f" "$out/" 2>/dev/null || cp "$src/$f" "$out/"
            done
        else
            cp -al "$src/." "$out/" 2>/dev/null || cp -a "$src/." "$out/"
            rm -rf "$out/.cache"
        fi
        pin_stamp "$out" "$rev"
        continue
    fi

    if ! command -v hf >/dev/null 2>&1; then
        echo "error: 'hf' CLI not found. Install with: uv tool install 'huggingface_hub[cli]'" >&2
        echo "       (or set MYNA_MODEL_SRC to a directory holding $(basename "$out")/)" >&2
        exit 1
    fi
    echo "model-${name}: downloading ${repo}@${rev:0:12} -> $out"
    hf download "$repo" --revision "$rev" --local-dir "$out" "${files[@]}"
    pin_stamp "$out" "$rev"
done

echo "done. components ready under $dest/"
