#!/usr/bin/env bash
# snapshot: dictation
# desktops: xubuntu kde
# shard: 23
# requires: E2E_TEXT_SNAP
# The held-text draft where the HUD hosts itself (Xubuntu, Plasma): a setup
# with a step holds the dictation back from the field, and myna-hud draws it
# in a bubble above the pill, as the GNOME extension does there (GNOME's VM
# has no extension, so the suite has nothing to prove on it).
#
#   1. while recording the words are held: the field stays empty, the daemon
#      publishes them as DraftText/DraftTail, and the HUD's window grows above
#      the pill to show them, still bottom centre, still taking no focus
#   2. at the end the whole transcript lands, nothing is held any more, and
#      the HUD logged no GTK critical
#
# The tree's myna-text (E2E_TEXT_SNAP) serves Numbers as digits, which needs
# no model component. The fake backend says "The quick brown fox" while
# recording and "jumps over the lazy dog." at the end.
set -uo pipefail
# shellcheck source=e2e-tests/suites/lib.sh
source "$(dirname "$0")/lib.sh"

REPO=$(git -C "$(dirname "$0")" rev-parse --show-toplevel)
FULL="The quick brown fox jumps over the lazy dog."
LIB='. myna-shot/dictation-lib.sh'
# shellcheck disable=SC2016 # expands in the VM
STORE='$HOME/snap/myna/common/.config/glib-2.0/settings/keyfile'
EDIT="python3 -I myna-shot/graphs-edit.py $STORE"
MODELS='gdbus call --session --dest com.canonical.Myna.Dictation --object-path /com/canonical/Myna/Dictation --method org.freedesktop.DBus.Properties.Get com.canonical.Myna.Dictation TextModels'
SETUP='{"id":"hud-draft","name":"Numbers","kind":"dictation","steps":[{"task":"text.numbers","on":true}],"outputs":[{"sink":{"kind":"type"}}]}'

dict() { on "$LIB; $1"; }
assert_dict() { # description command
    if dict "$2" >/dev/null 2>&1; then echo "PASS: $1"; else echo "FAIL: $1"; FAILED=1; fi
}
evidence() {
    dict "cd myna-shot/out
        cp field.json \"field-$1.json\" 2>/dev/null
        journalctl --user -u snap.myna.myna.service --no-pager -o short-precise > daemon.log 2>&1
        true" >/dev/null 2>&1
    return 0
}

case $DESKTOP in
    xubuntu) HOSTED=x11 ;;
    kde) HOSTED=layer-shell ;;
    *)
        echo "SKIP: $DESKTOP: the shell extension draws the draft there, and the VM has none"
        exit 0
        ;;
esac

echo "-- 0. the rig: the tree's myna-text, a setup with a step, the HUD host"
on 'mkdir -p myna-shot/out'
lxc file push --uid 1000 --gid 1000 "$REPO/tests/spread/adapter-smoke/fixture.wav" "$VM/home/ubuntu/myna-shot/speech.wav"
lxc file push "$E2E_TEXT_SNAP" "$VM/root/myna-text.snap"
assert_on "precondition: the backend is the fake" \
    'snap connections myna | grep -q "myna:backend.*myna-fake-backend:provider"'
assert_on "the tree's myna-text is installed and connected" \
    "sudo snap install --dangerous /root/myna-text.snap && sudo snap connect myna:backend myna-text:provider"
assert_on "the dictation language is English" "snap run myna.config set language en"
assert_on "a setup that turns numbers into digits is the active one" \
    "$EDIT add '$SETUP' set active-dictation-graph \"'hud-draft'\""
# A connection reaches only a daemon started after it.
assert_on "the daemon is restarted on the new connection" \
    "systemctl --user restart snap.myna.myna.service && $LIB && wait_until 30 dictation_state_is idle"
assert_on "the daemon lists the numbers step" "$LIB; wait_until 60 sh -c '$MODELS | grep -q text.numbers'"
assert_on "the virtual microphone is made the default source" "$LIB; mic_make_default"
dict 'mic_start myna-shot/speech.wav'
assert_dict "the field app is up" 'field_start'
dict journal_mark
assert_dict "the HUD host runs the HUD" 'hud_host_start'
assert_dict "as the session's kind of host ($HOSTED)" "hud_host_kind_is $HOSTED"
assert_dict "the HUD is registered with the daemon" 'wait_until 30 hud_registered'

echo "-- 1. the held words show in a bubble above the pill"
assert_dict "the field is cleared" 'field_clear'
assert_dict "the plain field is focused afresh" 'field_focus other && field_focus plain'
dict active_window_save
dict dictation_toggle
assert_dict "recording" 'wait_until 10 dictation_state_is recording'
assert_dict "the daemon holds the words back" 'wait_until 15 draft_held'
assert_dict "the bubble grows the HUD above the pill" 'wait_until 10 draft_bubble_shows'
assert_dict "the field is still empty" 'field_is plain ""'
assert_dict "the HUD is a no-focus notification window, bottom centre of the work area" 'pill_placed'
assert_dict "the field app is still the active window" 'active_window_kept'
dict 'CHECKPOINT_SUITE=hud-draft checkpoint 01-draft'
evidence 1

echo "-- 2. the words land and the bubble goes"
dict dictation_toggle
assert_dict "idle after the stop" 'wait_until 30 dictation_state_is idle'
assert_dict "the whole transcript is in the field" "wait_until 10 field_is plain '$FULL'"
assert_dict "nothing is held any more" '! draft_held'
assert_dict "the HUD is gone with the dictation" 'wait_until 10 pill_gone'
dict 'CHECKPOINT_SUITE=hud-draft checkpoint 02-typed'
assert_dict "the HUD logged no GTK critical" 'hud_log_clean'
evidence 2

dict 'mic_stop' >/dev/null 2>&1
suite_status
