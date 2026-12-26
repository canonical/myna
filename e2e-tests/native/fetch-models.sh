#!/usr/bin/env bash
# Fill CACHE with the blobs of the models the native lane installs (the ids in
# `models`, or E2E_NATIVE_MODELS): what is missing is downloaded, and every
# blob is checked against the registry's sha256 before it is kept. Nothing is
# installed on this machine. run.sh pushes the cache into the VM, whose
# `myna-models install` then reads the blobs and downloads nothing.
#
#   native/fetch-models.sh CACHE
set -euo pipefail

HERE=$(cd "$(dirname "$0")" && pwd)
cache=${1:?usage: fetch-models.sh CACHE}
models=${E2E_NATIVE_MODELS:-$(tr '\n' ' ' < "$HERE/models${DEBS:+-debs}")}
mkdir -p "$cache"
# Beside the cache, on disk: /tmp is memory.
scratch=$(mktemp -d "${cache%/}.scratch.XXXXXX")
trap 'rm -rf "$scratch"' EXIT
# shellcheck disable=SC2086 # the ids are words
PYTHONPATH=$HERE/../../server/src python3 -m myna.models install $models --dest "$scratch" --cache "$cache"
