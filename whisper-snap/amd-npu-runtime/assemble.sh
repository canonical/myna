#!/bin/bash
# Assemble the amd-npu-runtime component into <out>: FastFlowLM's Whisper
# engine libraries and xclbins, libhrx, and the myna shim built against the
# same commit's headers. Each input is fetched by pinned commit or release
# (pins.env, flm.sha256) and checked against its sha256 before use.
#
#   ./assemble.sh <out> <libgomp.so.1>
#
# shim/ is server/native/amd_npu_whisper, staged by dev/prepare.sh.
# AMD_NPU_FLM_URL and AMD_NPU_HRX_URL replace the download bases, e.g. with a
# file:// mirror; the sha256 checks still apply.
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
out="$(realpath -m "$1")"
gomp="$2"
# shellcheck source-path=SCRIPTDIR source=pins.env
. "$here/pins.env"
flm_url="${AMD_NPU_FLM_URL:-https://raw.githubusercontent.com/$FLM_REPO/$FLM_COMMIT}"
hrx_url="${AMD_NPU_HRX_URL:-https://github.com/$HRX_REPO/releases/download/$HRX_TAG}"

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

fetch() { # <url> <sha256> <dest>
    mkdir -p "$(dirname "$3")"
    curl -fsSL --retry 3 -o "$3" "$1"
    if ! echo "$2  $3" | sha256sum --check --status; then
        echo "error: $1 does not match its pinned sha256 $2" >&2
        exit 1
    fi
}

flm="$work/flm"
while read -r sha path; do
    fetch "$flm_url/$path" "$sha" "$flm/$path"
done <"$here/flm.sha256"

fetch "$hrx_url/$HRX_ASSET" "$HRX_SHA256" "$work/$HRX_ASSET"
hrx="$work/hrx"
mkdir "$hrx"
zstd -dc "$work/$HRX_ASSET" | tar -x -C "$hrx" --strip-components=1

xclbins="$out/xclbins/Whisper-V3-Turbo-NPU2"
mkdir -p "$out/lib" "$xclbins" "$out/share/doc/fastflowlm" "$out/share/doc/hrx"
install -m 755 "$flm/src/lib/hrx/libwhisper_npu.so" "$flm/src/lib/hrx/libq4_npu_eXpress.so" "$out/lib/"
install -m 755 "$hrx/lib/libhrx.so.0.1.0" "$out/lib/libhrx.so.0"
install -m 644 -T "$(realpath "$gomp")" "$out/lib/libgomp.so.1"
install -m 644 "$flm"/src/xclbins/Whisper-V3-Turbo-NPU2/*.xclbin "$xclbins/"
install -m 644 "$flm/LICENSE_BINARY.txt" "$flm/LICENSE_RUNTIME.txt" "$flm/README.md" "$out/share/doc/fastflowlm/"
install -m 644 "$hrx"/LICENSES/* "$out/share/doc/hrx/"

shim=(FLM_SRC="$flm/src" HRX_INC="$hrx/include/hrx" FLM_LIB="$out/lib" OUT="$work/shim")
if [ -x "$here/shim/build.sh" ]; then
    env "${shim[@]}" "$here/shim/build.sh"
else
    make -C "$here/shim" "${shim[@]}"
fi
install -m 755 "$work/shim/libmyna_npu_whisper.so" "$out/lib/"

# Every library resolves its dependencies from lib/ through an $ORIGIN
# runpath, or from core24; nothing is left to LD_LIBRARY_PATH.
core24="libc.so.6 libm.so.6 libdl.so.2 libpthread.so.0 libstdc++.so.6 libgcc_s.so.1 ld-linux-x86-64.so.2"
# shellcheck disable=SC2016  # the literal runpath token
origin='$ORIGIN'
for lib in "$out"/lib/*; do
    runpath="$(objdump -p "$lib" | awk '$1 == "RUNPATH" { print $2 }')"
    for needed in $(objdump -p "$lib" | awk '$1 == "NEEDED" { print $2 }'); do
        if [ -e "$out/lib/$needed" ]; then
            if [[ ":$runpath:" != *":$origin:"* ]]; then
                echo "error: $(basename "$lib") needs $needed but has no $origin runpath" >&2
                exit 1
            fi
        elif [[ " $core24 " != *" $needed "* ]]; then
            echo "error: $(basename "$lib") needs $needed, which neither lib/ nor core24 has" >&2
            exit 1
        fi
    done
done
exports="$(nm -D --defined-only "$out/lib/libmyna_npu_whisper.so")"
if ! grep -q ' T mnw_create$' <<<"$exports"; then
    echo "error: libmyna_npu_whisper.so does not export mnw_create" >&2
    exit 1
fi
