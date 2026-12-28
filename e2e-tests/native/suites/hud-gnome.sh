#!/usr/bin/env bash
# desktops: gnome
# The indicator on GNOME is the Shell extension `make install` puts in
# /usr/local/share/gnome-shell/extensions, driven by the installed daemon
# (the other desktops' pill is the host dictation.sh covers). After a login
# that enables it: the Shell loads it and keeps it active through a
# dictation, which is photographed on the real session for a person to look
# at, and the Shell logs no error of the extension's.
#
#   1. the extension is installed with its metadata
#   2. a fresh login with it enabled: the Shell reports it active
#   3. a dictation by the scripted backend: the field gets the words, the
#      extension stays active, the session is photographed
#   3b. with snapd holding a refresh back (a stand-in says so) the renderer
#      goes, comes back for a dictation and quits again; resident once let go
#   4. nothing of the extension's in the Shell's errors
# shellcheck disable=SC2016 # the commands expand in the VM
set -uo pipefail
# shellcheck source=e2e-tests/suites/lib.sh
source "$(dirname "$0")/../../suites/lib.sh"

REPO=$(git -C "$(dirname "$0")" rev-parse --show-toplevel)
UUID=myna-shell@canonical.com
LIB='. myna-shot/dictation-lib.sh'
SUITE_NAME=hud-gnome
export SUITE_NAME
dict() { on "$LIB; $1"; }
assert_dict() {
    if dict "$2" >/dev/null 2>&1; then echo "PASS: $1"; else echo "FAIL: $1"; FAILED=1; fi
}

echo "-- 1. the extension is installed"
assert_on "metadata.json is in the shared extensions directory" "test -s /usr/local/share/gnome-shell/extensions/$UUID/metadata.json"
assert_on "no snap path in the extension's metadata" "! grep -q snap /usr/local/share/gnome-shell/extensions/$UUID/metadata.json"

echo "-- 2. a fresh login with the extension enabled"
# Enabled once the old Shell is gone: a running Shell would load the extension
# and start its renderer while the session ends.
# The new Shell inherits the user manager's environment: it asks the stand-in
# snapd of step 3b, every 5 s.
on 'systemctl --user set-environment MYNA_SNAPD_SOCKET=/home/ubuntu/myna-shot/snapd.sock MYNA_SNAPD_POLL_S=5'
gnome_relogin "['$UUID']"
assert_on "the Shell reports the extension active (state 1)" "[ \"\$($EXTENSION_INFO | grep -o \"'state': <[0-9.]*>\" | grep -o '[0-9]' | head -1)\" = 1 ]"

echo "-- 3. a dictation with the extension up"
on 'mkdir -p myna-shot/out'
lxc file push --uid 1000 --gid 1000 "$REPO/tests/spread/adapter-smoke/fixture.wav" "$VM/home/ubuntu/myna-shot/speech.wav"
assert_dict "the fake backend answers alone" \
    'systemctl --user stop myna-server@whisper.socket myna-server@whisper.service && systemctl --user start myna-server@fake.socket && daemon_restart'
assert_dict "the virtual microphone is the default source" 'mic_make_default && default_source_is myna-e2e-mic'
dict 'mic_start myna-shot/speech.wav'
assert_dict "the virtual keyboard is up" 'keys_start'
assert_dict "the field app is up" 'field_start'
assert_dict "the field is focused" 'field_focus plain'
dict dictation_toggle
assert_dict "recording" 'wait_until 20 dictation_state_is recording'
assert_dict "the first segment lands" 'wait_until 10 field_is plain "The quick brown fox"'
session_shot recording
dict dictation_toggle
assert_dict "idle after the stop" 'wait_until 10 dictation_state_is idle'
assert_dict "the whole transcript is in the field" 'wait_until 10 field_is plain "The quick brown fox jumps over the lazy dog."'
assert_on "the extension is still active" "[ \"\$($EXTENSION_INFO | grep -o \"'state': <[0-9.]*>\" | grep -o '[0-9]' | head -1)\" = 1 ]"

echo "-- 3b. a held refresh sends the renderer away, a dictation brings it back"
# A renderer left running keeps snapd from refreshing the snap it is in (#38).
# The extension asks snapd whether it holds a refresh back; a stand-in answers.
assert_dict "the stand-in snapd is up" \
    'rm -f myna-shot/snapd.sock.held; (setsid python3 myna-shot/fake-snapd.py myna-shot/snapd.sock >myna-shot/out/fake-snapd.log 2>&1 </dev/null &); wait_until 10 test -S myna-shot/snapd.sock'
# The restart of step 3 can leave the renderer away for a while (the extension
# saw the daemon go and come back 16 ms apart in batch 71, #38 follow-up).
assert_dict "nothing held: the renderer is up" 'wait_until 60 pgrep -u $USER -x myna-hud'
dict 'touch myna-shot/snapd.sock.held'
assert_dict "held: the renderer goes at the next hidden moment" \
    'wait_until 60 sh -c "! pgrep -u $USER -x myna-hud"'
assert_on "the extension logged that it hid the renderer for the held refresh" \
    'journalctl --user --no-pager -o cat | grep -q "hiding the renderer for the held refresh"'
dict dictation_toggle
assert_dict "recording" 'wait_until 20 dictation_state_is recording'
assert_dict "the renderer is back for the dictation" 'wait_until 20 pgrep -u $USER -x myna-hud'
session_shot pill-after-held-refresh
dict dictation_toggle
assert_dict "idle after the stop" 'wait_until 10 dictation_state_is idle'
assert_dict "the renderer quits by itself again" 'wait_until 60 sh -c "! pgrep -u $USER -x myna-hud"'
assert_on "the extension logged that as an idle quit, not a crash" \
    'journalctl --user --no-pager -o cat | grep -q "renderer quit when idle"'
assert_on "...and did not restart it on a backoff" \
    '! journalctl --user --no-pager -o cat | grep "myna-shell" | grep -qE "failed .* times|giving up"'
dict 'rm -f myna-shot/snapd.sock.held'
assert_dict "let go: the renderer is resident again" 'wait_until 60 pgrep -u $USER -x myna-hud'
assert_on "the extension is still active" "[ \"\$($EXTENSION_INFO | grep -o \"'state': <[0-9.]*>\" | grep -o '[0-9]' | head -1)\" = 1 ]"
dict 'mic_stop' >/dev/null 2>&1

echo "-- 4. the Shell's errors"
# shellcheck disable=SC2016 # expands in the VM
# The Shell's own teardown abort at logout (tiling-assistant, no Myna code in
# it) is not ours: shell_crashes_unexplained keeps every other crash.
assert_on "the Shell never crashed (but for its own teardown abort at logout)" \
    '. myna-shot/dictation-lib.sh; ! journalctl --user --since "$(uptime -s)" --no-pager -o cat | shell_crashes_unexplained | grep -q .'
assert_on "the Shell logged nothing of the extension's" \
    '! journalctl --user --no-pager -o cat | grep -i "myna-shell" | grep -iE "error|exception|JS ERROR"'

suite_status
