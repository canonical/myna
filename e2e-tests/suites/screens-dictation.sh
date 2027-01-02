#!/usr/bin/env bash
# snapshot: dictation
# shard: 18
# The Dictation tab's own rows and the main menu, driven the way a person
# drives them, against the real daemon (the fake backend, so nothing here
# waits on a model): each change must land in the keyfile and the daemon
# must say it took it live.
#
#   1. every row of the Settings group is there, named, and the page has no
#      unnamed control; Escape and Back return from the editor and Plugins
#   2. Sounds off greys Preview and a dictation then plays no cue stream into
#      PipeWire; back on re-enables and a dictation plays them
#   3. Sound style Marimba lands in the keyfile; Preview calls the daemon's
#      PreviewSounds with that set (the cue streams of two sets look alike
#      in PipeWire, so that the daemon switched sets live is not proven)
#   4. Preview while dictating is refused by the daemon and shows a toast;
#      with the daemon stopped it is a toast too
#   5. Indicator style, When to transcribe and Stop after silence land in the
#      keyfile, and the daemon serves the indicator style to the HUD (its
#      HudStyle property); the silence timeout has no observable but the
#      keyfile short of waiting it out, so that the daemon takes it live is
#      not proven here
#   6. the keyboard shortcut row records keys and the desktop binds them
#   7. the main menu: About names the snap's version; Report an Issue hands
#      the desktop the issue form with the diagnostics report prefilled
#      (the browser is a stand-in that records the URI)
#   7b. a vocabulary entry refused as a duplicate carries the invalid state
#      over AT-SPI (the red outline is no state a screen reader reads), and
#      editing it clears it
#   8. nothing above made Settings print a GTK critical or warning
# shellcheck disable=SC2016 # the assertions expand in the VM
set -uo pipefail
# shellcheck source=e2e-tests/suites/lib.sh
source "$(dirname "$0")/lib.sh"

REPO=$(git -C "$(dirname "$0")" rev-parse --show-toplevel)
LIB='. myna-shot/dictation-lib.sh'
S=shots/screens-dictation
# shellcheck disable=SC2016 # expands in the VM
KEYFILE='$HOME/snap/myna/common/.config/glib-2.0/settings/keyfile'
# shellcheck disable=SC2016 # expands in the VM
URIS='$HOME/myna-shot/out/uris.txt'
# shellcheck disable=SC2016 # expands in the VM, whose steps run in myna-shot
INLIB='. $HOME/myna-shot/dictation-lib.sh'

dict() { on "$LIB; $1"; }
assert_dict() { # description command
    if dict "$2" >/dev/null 2>&1; then echo "PASS: $1"; else echo "FAIL: $1"; FAILED=1; fi
}
SW=switch
[ "$REL" != noble ] || SW='check box'
step() { echo "-- $1. $2"; }
# stored KEY VALUE: the keyfile holds KEY=VALUE.
stored() { printf 'grep -qFx "%s=%s" %s' "$1" "$2" "$KEYFILE"; }
# hud_style_is NICK: the daemon's HudStyle property, which it pushes to the HUD.
hud_style_is() { printf "bash -c '%s; [ \"\$(dictation_prop HudStyle)\" = %s ]'" "$INLIB" "$1"; }
# What the daemon answered to Settings' PreviewSounds calls, read from the
# session bus (tools/preview-reply.py), not from the daemon's own log.
# shellcheck disable=SC2016 # expands in the VM
MON='$HOME/myna-shot/out/preview.mon'
# shellcheck disable=SC2016 # expands in the VM
answered() { printf "python3 -I \$HOME/myna-shot/preview-reply.py %s marimba | grep -qxF '%s'" "$MON" "$1"; }
MENU=("click:Main Menu")
# A combo row opens its list on a click; Down moves from the shown choice.
pick() { # row downs
    local keys=() i
    for ((i = 0; i < $2; i++)); do keys+=(key:Down); done
    printf '%s\n' "click:$1@combo box" wait:1 "${keys[@]}" key:Return
}
mapfile_pick() { mapfile -t "$1" < <(pick "$2" "$3"); }

step 0 "the rig: the fake speech backend, a virtual microphone, a stand-in browser"
on 'mkdir -p myna-shot/out .local/share/applications'
lxc file push --uid 1000 --gid 1000 "$REPO/tests/spread/adapter-smoke/fixture.wav" \
    "$VM/home/ubuntu/myna-shot/speech.wav"
assert_on "precondition: the speech backend is the fake" \
    'snap connections myna | grep -q "myna:backend.*myna-fake-backend:provider"'
assert_dict "the virtual microphone is made the default source" 'mic_make_default'
dict 'mic_start myna-shot/speech.wav'
assert_dict "the virtual keyboard is up" 'keys_start'
assert_dict "the field app is up" 'field_start'
assert_dict "the plain field is focused" 'field_focus plain'
assert_soon "the daemon is idle" "$LIB && dictation_state_is idle"
VERSION=$(on "snap list myna | awk 'NR==2 {print \$2}'")
echo "myna snap version: $VERSION"
CAPTURE=$(mktemp -d)
cat > "$CAPTURE/uri-capture.sh" <<'EOF'
#!/bin/sh
echo "$1" >> /home/ubuntu/myna-shot/out/uris.txt
EOF
cat > "$CAPTURE/uri-capture.desktop" <<'EOF'
[Desktop Entry]
Type=Application
Name=URI capture
Exec=/home/ubuntu/myna-shot/uri-capture.sh %u
MimeType=x-scheme-handler/https;x-scheme-handler/http;
NoDisplay=true
EOF
lxc file push --uid 1000 --gid 1000 --mode 0755 "$CAPTURE/uri-capture.sh" "$VM/home/ubuntu/myna-shot/uri-capture.sh"
lxc file push --uid 1000 --gid 1000 "$CAPTURE/uri-capture.desktop" "$VM/home/ubuntu/.local/share/applications/uri-capture.desktop"
rm -r -- "$CAPTURE"
on 'update-desktop-database ~/.local/share/applications; mkdir -p ~/.config; printf "[Default Applications]\nx-scheme-handler/https=uri-capture.desktop\nx-scheme-handler/http=uri-capture.desktop\n" > ~/.config/mimeapps.list; gio mime x-scheme-handler/https' 2>&1
assert_on "https links open the stand-in browser" \
    'gio mime x-scheme-handler/https | grep -q "Default application.*uri-capture.desktop"'

step 1 "the rows, their names, and the way back"
shot --polkit allow \
    waitfor:Diagnostics \
    "waitfor:Press to start and stop" "waitfor:When to transcribe@combo box" \
    "waitfor:Indicator style@combo box" "waitfor:Sounds on start, stop and error@$SW" \
    "waitfor:Sound style@combo box" "waitfor:Preview sound style" "waitfor:Vocabulary" \
    unnamed shot:$S/01-rows.png \
    "waitfor:Add Setup" "click:As spoken@list item" "waitfor:Delete Setup" unnamed key:Escape "waitfor:Past Dictations" \
    "click:As spoken@list item" "waitfor:Delete Setup" "click:Back" "waitfor:Past Dictations" \
    "click:Plugins@list item" "waitfor:Speech Models" unnamed \
    key:Escape "waitfor:Plugins@list item" "waitfor:Past Dictations" \
    || { echo "the Dictation tab did not show its rows" >&2; FAILED=1; }

step 1b "the setups list, as it looks wide and narrow"
# The same driver in a 520 px wide screen, the width of a half-screen window.
shot_narrow() { on "SHOT_SCREEN=520x900 myna-shot/shot.sh --display $SHOT_DISPLAY $(printf '%q ' "$@")"; }
shot --polkit allow waitfor:Diagnostics "waitfor:Press to start and stop" \
    "scrollat:550,500#20" "waitfor:Interpreter@list item" shot:$S/01b-setups-wide.png \
    || { echo "the setups list did not show" >&2; FAILED=1; }
shot_narrow --polkit allow waitfor:Diagnostics "waitfor:Press to start and stop" \
    "scrollat:250,500#20" "waitfor:Interpreter@list item" shot:$S/01c-setups-narrow.png \
    || { echo "the setups list did not show narrow" >&2; FAILED=1; }

shot --polkit allow waitfor:Diagnostics "waitfor:Clean and tidy@list item" \
    "click:Clean and tidy@list item" "waitfor:Delete Setup" "scrollat:550,500#30" \
    shot:$S/01d-steps-wide.png \
    || { echo "the steps of Clean and tidy did not show" >&2; FAILED=1; }
shot_narrow --polkit allow waitfor:Diagnostics "waitfor:Clean and tidy@list item" \
    "click:Clean and tidy@list item" "waitfor:Delete Setup" "scrollat:250,500#30" \
    shot:$S/01e-steps-narrow.png \
    || { echo "the steps of Clean and tidy did not show narrow" >&2; FAILED=1; }

step 2 "Sounds off greys Preview, and the daemon follows"
on 'rm -f myna-shot/out/cues-off.txt myna-shot/out/cues-on.txt' >/dev/null 2>&1
assert_dict "the PipeWire monitor is up" 'cue_watch_start; wait_until 10 sh -c "[ -s $CUE_LOG ]"'
# The dictations run with Settings closed: a press while another window has
# the focus is refused (no text field focused), and the field app is only
# the active window then.
shot --polkit allow \
    waitfor:Diagnostics "enabled:Preview sound style" \
    "click:Sounds on start, stop and error@$SW" \
    "$(poll "$(stored sounds false)")" "disabled:Preview sound style" shot:$S/02-sounds-off.png \
    || { echo "the Sounds switch failed" >&2; FAILED=1; }
assert_dict "a dictation with sounds off ends" \
    'field_focus plain && sleep 2 && cue_mark && dictate_once && sleep 1 && cues_since_mark > $HOME/myna-shot/out/cues-off.txt'
shot --polkit allow \
    waitfor:Diagnostics "disabled:Preview sound style" \
    "click:Sounds on start, stop and error@$SW" \
    "$(poll "! $(stored sounds false)")" "enabled:Preview sound style" \
    || { echo "the Sounds switch failed" >&2; FAILED=1; }
assert_dict "a dictation with sounds on ends" \
    'field_focus plain && sleep 2 && cue_mark && dictate_once && sleep 1 && cues_since_mark > $HOME/myna-shot/out/cues-on.txt'
assert_on "with sounds off a dictation played no cue" '[ "$(cat myna-shot/out/cues-off.txt)" = 0 ]'
assert_on "with sounds on it played cues" '[ "$(cat myna-shot/out/cues-on.txt)" -ge 1 ]'

step 2b "a setup whose steps are not installed says so, and types the words as heard"
# shellcheck disable=SC2016 # expands in the VM
EDIT='python3 -I myna-shot/graphs-edit.py $HOME/snap/myna/common/.config/glib-2.0/settings/keyfile'
TIDY='{"id":"tidy","name":"Clean and tidy","kind":"dictation","preset":"clean-and-tidy","steps":[{"task":"text.cleanup","on":true},{"task":"text.numbers","on":true},{"task":"text.punctuation","on":true}],"outputs":[{"sink":{"kind":"type"}}]}'
assert_on "Clean and tidy, picked as Settings stores it, is the active setup" \
    "$EDIT add '$TIDY' set active-dictation-graph \"'tidy'\""
assert_dict "a dictation under it ends in a notice" \
    'field_clear && field_focus plain && sleep 2 && dictation_toggle && wait_until 20 dictation_state_is recording && dictation_toggle && wait_until 60 dictation_state_is notice'
assert_dict "the notice says a step needs installing and the words show as heard" \
    'dictation_prop StatusMessage | tee myna-shot/out/notice-tidy.txt | grep -q "installed, so the words show as they were heard"'
assert_dict "the words reached the field anyway" 'wait_until 20 field_filled plain'
assert_on "the setup is put back" "$EDIT set active-dictation-graph \"'just-my-words'\""
assert_dict "the daemon is idle again" 'wait_until 30 dictation_state_is idle'

step 3 "Sound style Marimba, and Preview plays that set"
on "setsid -f dbus-monitor --session > $MON 2>&1 </dev/null" >/dev/null 2>&1
# The dropdown lists the schema's default first, then the rest in schema order, and the
# open list starts on the saved choice: the Downs to Marimba are its place in that order.
MARIMBA_DOWNS=$(python3 -I - "$REPO/client/data/glib-2.0/schemas/com.canonical.Myna.Dictation.gschema.xml" <<'PY'
import sys
import xml.etree.ElementTree as ET

root = ET.parse(sys.argv[1]).getroot()
nicks = [v.get("nick") for e in root.iter("enum") if e.get("id", "").endswith(".SoundSet") for v in e]
key = next(k for k in root.iter("key") if k.get("name") == "sound-set")
default = key.findtext("default").strip("'")
print(([default] + [n for n in nicks if n != default]).index("marimba"))
PY
)
mapfile_pick PICK_MARIMBA "Sound style" "$MARIMBA_DOWNS"
shot --polkit allow \
    waitfor:Diagnostics "${PICK_MARIMBA[@]}" \
    "$(poll "$(stored sound-set "'marimba'")")" shot:$S/03-marimba.png \
    "click:Preview sound style" \
    "$(poll "$(answered ok)")" \
    || { echo "Sound style or Preview failed" >&2; FAILED=1; }
assert_on "the keyfile holds marimba" "$(stored sound-set "'marimba'")"
assert_on "the daemon accepted the preview of the chosen set" "$(answered ok)"

step 4 "Preview while dictating, and with no daemon, is a toast"
# The busy refusal is the daemon's: asked over the bus, with no window moving
# the focus, so it holds on every desktop. The press goes into the field app,
# which Settings in front would refuse on Xfce (no text field focused).
assert_dict "recording, with the field app focused" \
    'field_focus plain && dictation_toggle && wait_until 20 dictation_state_is recording'
assert_dict "PreviewSounds while recording is refused as busy, by its error name" \
    'gdbus call --session --dest $DAEMON --object-path $DAEMON_PATH --method $DAEMON.PreviewSounds marimba 2>&1 | grep -q "Error.Busy"'
# What Settings shows for it needs the dictation to outlive Settings opening.
# On Xfce Settings runs in the real session and takes the focus, which ends a
# field-bound dictation (as on every desktop, see dictation.sh 3b); on GNOME
# and Plasma it runs under its own Xvfb and never does.
if [ "$DESKTOP" != xubuntu ]; then
    shot --polkit allow \
        waitfor:Diagnostics \
        "click:Preview sound style" "waitfor:Finish dictating to preview sounds" shot:$S/04-busy.png \
        "$(poll "$(answered com.canonical.Myna.Dictation.Error.Busy)")" \
        || { echo "the busy toast failed" >&2; FAILED=1; }
fi
assert_dict "the dictation ends" 'dictation_state_is recording && dictation_toggle; wait_until 60 dictation_state_is idle'
shot --polkit allow \
    waitfor:Diagnostics "sh:systemctl --user stop snap.myna.myna.service" \
    "click:Preview sound style" "waitfor:Myna is not running" shot:$S/05-not-running.png \
    || { echo "the not-running toast failed" >&2; FAILED=1; }
on 'systemctl --user start snap.myna.myna.service' >/dev/null 2>&1
assert_soon "the daemon is back" "$LIB && dictation_state_is idle"

step 5 "Indicator style, When to transcribe and Stop after silence"
mapfile_pick PICK_RIBBON "Indicator style" 1
# The silence row is a spin row; reached from Preview by the keyboard.
shot --polkit allow \
    waitfor:Diagnostics "${PICK_RIBBON[@]}" \
    "$(poll "$(stored hud-style "'ribbon'")")" "$(poll "$(hud_style_is ribbon)")" \
    "click:When to transcribe@combo box" wait:1 key:Up key:Return "$(poll "$(stored streaming-mode "'streaming'")")" \
    "click:Sound style@combo box" wait:1 key:Escape wait:1 key:Tab wait:0.3 key:Tab wait:0.3 key:ctrl+a type:45 key:Tab \
    "$(poll "$(stored silence-timeout 45)")" \
    shot:$S/06-rows-changed.png \
    || { echo "a Dictation row did not land" >&2; FAILED=1; }
assert_on "the indicator style is ribbon in the keyfile" "$(stored hud-style "'ribbon'")"
assert_on "the daemon serves it to the HUD live" "$(hud_style_is ribbon)"
assert_on "When to transcribe is stored" "$(stored streaming-mode "'streaming'")"
assert_on "the silence timeout is 45 in the keyfile" "$(stored silence-timeout 45)"

step 6 "the keyboard shortcut row records keys"
shot --polkit allow \
    waitfor:Diagnostics "opens:Set up@$BTN=Press a shortcut…" shot:$S/07-recording.png \
    key:super+alt+m "waitfor:Change@$BTN" shot:$S/08-recorded.png \
    || { echo "recording the shortcut failed" >&2; FAILED=1; }
# shellcheck disable=SC2016 # expands in the VM
case $DESKTOP in
    gnome) assert_soon "the desktop binds Super+Alt+M" \
        'dconf dump /org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/ | grep -Eqi "<(Super|Alt)><(Super|Alt)>m"' ;;
    xubuntu) assert_soon "the desktop binds Super+Alt+M" \
        'xfconf-query -c xfce4-keyboard-shortcuts -lv | grep -Eqi "<(Super|Alt)><(Super|Alt)>m"' ;;
    kde) assert_soon "the desktop binds Super+Alt+M" \
        'grep -rliq "Toggle" "$HOME/.local/share/applications"' ;;
esac

step 7 "the main menu: About and Report an Issue"
shot --polkit allow \
    waitfor:Diagnostics "${MENU[@]}" key:Down key:Down key:Return \
    "waitfor:Website" "waitfor:$VERSION" shot:$S/09-about.png key:Escape "gone:Website" \
    || { echo "About failed" >&2; FAILED=1; }
shot --polkit allow \
    waitfor:Diagnostics "${MENU[@]}" key:Down key:Return \
    "$(poll "grep -q 'issues/new?template=report.yml&diagnostics=' $URIS")" \
    || { echo "Report an Issue handed nothing to the browser" >&2; FAILED=1; }
# shellcheck disable=SC2016 # expands in the VM
assert_on "exactly one link was opened" '[ "$(wc -l < '"$URIS"')" = 1 ]'
assert_on "it is the report form on GitHub" \
    "grep -q '^https://github.com/canonical/myna/issues/new?template=report.yml&diagnostics=' $URIS"
# shellcheck disable=SC2016 # expands in the VM
assert_on "the prefilled report names the installed snap's version" \
    'python3 -I -c "import sys,urllib.parse as u; t=u.unquote_plus(open(sys.argv[1]).read().split(\"diagnostics=\",1)[1]); sys.exit(0 if sys.argv[2] in t else 1)" '"$URIS $VERSION"
# shellcheck disable=SC2016 # expands in the VM
assert_on "and no filesystem path of the user" \
    'python3 -I -c "import sys,urllib.parse as u; t=u.unquote_plus(open(sys.argv[1]).read().split(\"diagnostics=\",1)[1]); sys.exit(1 if \"/home/\" in t else 0)" '"$URIS"
on "cp $URIS myna-shot/out/uris-copy.txt" >/dev/null 2>&1

step 7b "a refused entry is invalid to a screen reader, not only red"
shot --polkit allow \
    waitfor:Diagnostics "click:Vocabulary@list item" "waitfor:Add a word or phrase" \
    "click:Add a word or phrase" "type:myna" key:Return "waitfor:myna" \
    "click:Add a word or phrase" "type:myna" key:Return \
    "invalid:Add a word or phrase" shot:$S/10-refused-entry.png \
    "type:x" "valid:Add a word or phrase" \
    || { echo "a refused vocabulary entry was not invalid over AT-SPI" >&2; FAILED=1; }

step 8 "Settings printed no critical or warning"
assert_on "app.log has no GTK or GLib critical or warning" \
    '. myna-shot/dictation-lib.sh; app_log_clean myna-shot/out/app.log'
on 'journalctl --user --no-pager -o short-precise > myna-shot/out/user-journal.log 2>&1; true' >/dev/null 2>&1
suite_status
