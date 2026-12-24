#!/usr/bin/env bash
# The myna snap with its binaries replaced by coverage-instrumented builds, for
# an E2E_COVERAGE run: every process of the snap then writes its profile as it
# runs into $SNAP_USER_COMMON/prof, the one directory the confinement lets it
# write that the suites can read back.
#
# Usage: cov-snap.sh IN.snap BINDIR OUT.snap
#   BINDIR holds the instrumented myna-desktop and myna (the HUD and captions
#   need libadwaita 1.6, which the noble workshop lacks: they stay as built).
set -euo pipefail

IN=$1 BINDIR=$2 OUT=$3
work=$(mktemp -d "${TMPDIR:-/var/tmp}/cov-snap.XXXXXX")
trap 'rm -rf "$work"' EXIT
unsquashfs -q -d "$work/root" "$IN"
for bin in myna-desktop myna; do
    [ -f "$work/root/bin/$bin" ] || { echo "cov-snap: $IN has no bin/$bin" >&2; exit 1; }
    install -m 755 "$BINDIR/$bin" "$work/root/bin/$bin"
done
python3 -I - "$work/root/meta/snap.yaml" <<'PY'
import sys

path = sys.argv[1]
text = open(path).read()
line = "  LLVM_PROFILE_FILE: $SNAP_USER_COMMON/prof/%c%p-%m.profraw\n"
if "\nenvironment:\n" not in text:
    sys.exit("cov-snap: snap.yaml has no top-level environment")
open(path, "w").write(text.replace("\nenvironment:\n", "\nenvironment:\n" + line, 1))
PY
mksquashfs "$work/root" "$OUT" -noappend -all-root -comp xz -quiet >/dev/null
echo "cov-snap: $OUT"
