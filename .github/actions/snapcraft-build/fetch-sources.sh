#!/usr/bin/env bash
# Fetch each part source that is a pinned tarball URL (it has a
# source-checksum) into SNAP_DIR/.sources, retrying, and point the CI
# checkout's snapcraft.yaml at the local copy: snapcraft fetches inside the
# build instance once and a codeload 504 failed the build (run 51216349659).
set -euo pipefail
yaml=$SNAP_DIR/snap/snapcraft.yaml
mkdir -p "$SNAP_DIR/.sources"
python3 - "$yaml" <<'PY' | while read -r url sum; do
import re, sys
text = open(sys.argv[1]).read()
for m in re.finditer(r'^\s+source: (https://\S+\.tar\.\w+)\n\s+source-checksum: sha256/(\w+)', text, re.M):
    print(m.group(1), m.group(2))
PY
    file=$SNAP_DIR/.sources/$(echo "$url" | sed 's|^https://||; s|[/:]|_|g')
    if ! { [ -f "$file" ] && echo "$sum  $file" | sha256sum -c --quiet -; }; then
        curl -fsSL --retry 8 --retry-all-errors --retry-delay 10 -o "$file" "$url"
        echo "$sum  $file" | sha256sum -c --quiet -
    fi
    sed -i "s|source: $url|source: ${file#"$SNAP_DIR"/}|" "$yaml"
    echo "fetched $url"
done
