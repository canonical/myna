#!/usr/bin/env bash
# Dictate one clip through dev/dev-up.sh's tree daemon and tree backend and
# check the text lands in a focused GTK field. Run it under
# dev/gated-tests.sh (a private bus, PipeWire graph with a virtual mic and
# IBus daemon), which `make dev-up-smoke` does; it never touches the desktop's.
#
# Needs Xvfb, xdotool, espeak-ng, pw-play and python3-gi (GTK 4).
set -euo pipefail

ROOT=$(cd "$(dirname "$0")/.." && pwd)
WORK=$(mktemp -d)
WANT="hello from the tree daemon"
export DISPLAY=:77

cleanup() {
    "$ROOT/dev/dev-up.sh" down >/dev/null 2>&1 || true
    kill "${FIELD:-}" "${XVFB:-}" 2>/dev/null || true
    rm -rf "$WORK"
}
trap cleanup EXIT

cat >"$WORK/field.py" <<'PY'
import sys

import gi

gi.require_version("Gtk", "4.0")
from gi.repository import GLib, Gtk

out = sys.argv[1]
app = Gtk.Application(application_id="org.example.DevUpField")


def activate(app):
    window = Gtk.ApplicationWindow(application=app, title="devup-field")
    entry = Gtk.Entry()
    window.set_child(entry)
    window.present()
    entry.grab_focus()

    def dump():
        with open(out, "w") as f:
            f.write(entry.get_text())
        return True

    GLib.timeout_add(100, dump)


app.connect("activate", activate)
app.run([])
PY

Xvfb "$DISPLAY" -screen 0 800x300x24 >/dev/null 2>&1 &
XVFB=$!
sleep 1

"$ROOT/dev/dev-up.sh" up --backend fake --no-config -- --transcript "$WANT"
GDK_BACKEND=x11 GTK_IM_MODULE=ibus python3 "$WORK/field.py" "$WORK/field.txt" &
FIELD=$!
sleep 2
xdotool search --name devup-field windowfocus
sleep 1

espeak-ng -w "$WORK/clip.wav" "testing one two three four five six"
toggle() { "${MYNA_DEV_TARGET:-$ROOT/client/target}/debug/myna-desktop" --toggle; }
toggle
sleep 1
pw-play --target myna-virtual-speaker "$WORK/clip.wav"
sleep 0.5
toggle
sleep 3

got=$(cat "$WORK/field.txt")
[ "$got" = "$WANT" ] || { echo "dev-up-smoke: field holds [$got], wanted [$WANT]" >&2; exit 1; }
"$ROOT/dev/dev-up.sh" down
if [ -e "$XDG_RUNTIME_DIR/myna-dev" ]; then
    echo "dev-up-smoke: dev-down left state behind" >&2
    exit 1
fi
echo "dev-up-smoke: ok, typed [$got]"
