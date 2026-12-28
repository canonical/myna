#!/bin/bash
# Lab probe: can a field app's window be focused on GNOME, what the Shell's window list says, and a real pointer.
# Push, with --snapshot rig: dictation-lib.sh field-app.py.
cd ~/lab || exit 1
mkdir -p out ~/myna-shot/out
cp dictation-lib.sh field-app.py ~/myna-shot/ && chmod +x ~/myna-shot/field-app.py
# shellcheck source=e2e-tests/tools/dictation-lib.sh
source ~/myna-shot/dictation-lib.sh
session_env
echo "session: type=$XDG_SESSION_TYPE desktop=$XDG_CURRENT_DESKTOP display=${WAYLAND_DISPLAY:-}${DISPLAY:-}" | tee out/probe.txt
windows() {
    gdbus call --session --dest org.gnome.Shell --object-path /org/gnome/Shell/Introspect \
        --method org.gnome.Shell.Introspect.GetWindows 2>&1 | cut -c1-1500
}
field_start || { echo "no field app"; exit 1; }
echo "-- windows after start" | tee -a out/probe.txt; windows | tee -a out/probe.txt
if field_focus plain; then echo "focus plain: ok" | tee -a out/probe.txt; else echo "focus plain: FAILED" | tee -a out/probe.txt; fi
cat "$FIELD_STATE" | tee -a out/probe.txt
echo "-- windows after focus" | tee -a out/probe.txt; windows | tee -a out/probe.txt
CHECKPOINT_SUITE=gnome-focus checkpoint 1-after-focus
journalctl --user --no-pager -o short-precise --since "-3min" | grep -iE "gnome-shell|mutter|focus|field" | tail -n 40 > out/shell-journal.txt
