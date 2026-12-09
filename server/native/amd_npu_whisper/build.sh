#!/bin/bash
# Build libmyna_npu_whisper.so, the C API myna.testbed.amd_npu loads, against
# FastFlowLM's Whisper engine libraries.
#
#   FLM_INC=<flm-dev-kit/FLM_DLL/include> HRX_INC=<HRX package include/hrx> \
#   FLM_LIB=<dir with the three libs> OUT=<dir> [FLM_VERSION=bbc81315] build.sh
#
# Writes $OUT/libmyna_npu_whisper.so with an $ORIGIN runpath.
#
# The shim, libwhisper_npu.so, libq4_npu_eXpress.so, libhrx.so.0, the headers
# and the xclbins are one unit, pinned to one FastFlowLM commit: the C++ types
# that cross into the libraries have changed layout between commits without
# any mangled name changing, so a shim built on other headers links cleanly
# and corrupts memory. The headers are the ones the engine libraries were
# built from (flm-dev-kit's, not the flm application's src/include, which has
# diverged). Bump them together.
set -euo pipefail

: "${FLM_INC:?flm-dev-kit/FLM_DLL/include directory}"
: "${HRX_INC:?hrx release include/hrx directory}"
: "${FLM_LIB:?directory holding libwhisper_npu.so, libq4_npu_eXpress.so, libhrx.so.0}"
: "${OUT:?output directory}"
here="$(cd "$(dirname "$0")" && pwd)"
mkdir -p "$OUT"

CXX="${CXX:-g++}"
cxxflags=(
    # Default visibility: the header-only HRX runtime singletons
    # (hrx::Runtime::get()::r, buf_coh(), exe_cache()) are STB_GNU_UNIQUE in
    # libwhisper_npu, and the shim's copies must merge into the same instance.
    -std=c++20 -O2 -fPIC
    # The libraries use zmm throughout; inline helpers taking __m512 must keep
    # one calling convention in every copy that can interpose.
    -mavx2 -mfma -mavx512f -mavx512bw -mavx512vl -mavx512dq
    # FLM_USE_HRX changes the layout of FLM's bytes/buffer types.
    -DFLM_USE_HRX=1 -DUSEAVX2=1
    "-DMNW_FLM_VERSION=\"${FLM_VERSION:-unknown}\""
    # -isystem: their headers' warnings are not ours to fix.
    -I"$here" -isystem "$FLM_INC" -isystem "$HRX_INC"
    -Wall -Wextra -Wno-psabi
)

"$CXX" "${cxxflags[@]}" -c "$here/myna_npu_whisper.cpp" -o "$OUT/myna_npu_whisper.o"

# --no-allow-shlib-undefined: libwhisper_npu takes SafeTensors::load_weights
# from libq4_npu_eXpress without a NEEDED on it, so the shim must link both.
# -lstdc++ first: the FLM libraries re-export GCC 13's libstdc++_nonshared
# symbols, which must bind to the system libstdc++ with a version.
"$CXX" -shared -o "$OUT/libmyna_npu_whisper.so" "$OUT/myna_npu_whisper.o" \
    -Wl,--no-undefined -Wl,--no-allow-shlib-undefined -Wl,--as-needed \
    -Wl,-rpath,\$ORIGIN \
    -lstdc++ -L"$FLM_LIB" -lwhisper_npu -lq4_npu_eXpress -l:libhrx.so.0
rm -f "$OUT/myna_npu_whisper.o"
