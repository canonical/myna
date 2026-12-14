#!/bin/bash
# Pack the driver snap with the harness's field app in it.
set -euo pipefail
cd "$(dirname "$0")"
umask 022
install -m 0755 ../../tools/field-app.py bin/field-app.py
trap 'rm -f bin/field-app.py' EXIT
snapcraft pack "$@"
