#!/usr/bin/env bash
# The native Debian packages on a machine with no snapd (native/run.sh --debs):
# what `apt install ./myna*.deb` gives a person, end to end. The scripted
# `fake` speech family answers (the archive carries no model runtime), so what
# is proven is the packaging and the wiring, not recognition: the units, the
# dictation through the daemon and IBus into a field, the HUD, a text step
# through the provider, file transcription and the command line.
#
#   1. no snapd; the packages are installed, no file of theirs is another's
#   2. the units are enabled and the install is live under systemd's user manager
#   3. a toggle dictates into a plain field through IBus
#   4. the whole transcript is in the field
#   5. the command line: status, devices, models, transcribe, process, config
#   6. the HUD: the Shell extension of myna-config on a fresh login, active through a dictation
# shellcheck disable=SC2016 # the assertions expand in the VM
set -uo pipefail
# shellcheck source=e2e-tests/suites/lib.sh
source "$(dirname "$0")/../../suites/lib.sh"

REPO=$(git -C "$(dirname "$0")" rev-parse --show-toplevel)
FIRST="The quick brown fox"
FULL="The quick brown fox jumps over the lazy dog."
LIB='. myna-shot/dictation-lib.sh'

dict() { on "$LIB; $1"; }
assert_dict() { # description command
    if dict "$2" >/dev/null 2>&1; then echo "PASS: $1"; else echo "FAIL: $1"; FAILED=1; fi
}
evidence() {
    dict "cd myna-shot/out
        cp field.json \"field-$1.json\" 2>/dev/null
        journalctl --user -u myna-desktop.service --no-pager -o short-precise > daemon-$1.log 2>&1
        { ibus address; ibus engine; } > ibus-$1.txt 2>&1
        true" >/dev/null 2>&1
    return 0
}

on 'mkdir -p myna-shot/out'
lxc file push --uid 1000 --gid 1000 "$REPO/tests/spread/adapter-smoke/fixture.wav" "$VM/home/ubuntu/myna-shot/speech.wav"
lxc file push --uid 1000 --gid 1000 --mode 0755 "$REPO/install/live-check.sh" "$VM/home/ubuntu/myna-shot/live-check.sh"

echo "-- 1. no snapd, the packages installed"
assert_on "no snap command" '! command -v snap'
assert_on "no snapd state" '[ ! -e /var/lib/snapd ] && [ ! -e /snap ]'
assert_on "snapd is not installed" '! dpkg-query -W -f="\${Status}" snapd 2>/dev/null | grep -q "install ok installed"'
for pkg in myna myna-common myna-daemon myna-cli myna-text myna-piper myna-diarization myna-server myna-models myna-config; do
    assert_on "$pkg is installed" "dpkg-query -W -f='\${Status}' $pkg | grep -q 'install ok installed'"
done
assert_on "dpkg finds no file in two packages" '! dpkg-query -S /usr/bin/myna /usr/bin/myna-desktop /usr/bin/myna-config /usr/libexec/myna-config/myna-hud-host 2>&1 | grep -q "diversion\|,"'
assert_on "nothing under /usr/local" '[ -z "$(ls /usr/local/bin /usr/local/lib 2>/dev/null | grep -i myna)" ]'
assert_on "dpkg --verify is clean for the Myna packages" '! dpkg --verify myna-daemon myna-cli myna-text myna-piper myna-diarization myna-server myna-common myna-models 2>&1 | grep -q .'

echo "-- 2. the units under systemd's user manager"
assert_on "the daemon unit is enabled for every login" 'systemctl --user is-enabled myna-desktop.service'
assert_on "the provider sockets are enabled" 'systemctl --user is-enabled myna-text.socket myna-piper.socket myna-diarization.socket'
on 'systemctl --user stop myna-desktop.service "myna-*.socket" "myna-*.service"' >/dev/null
assert_on "install/live-check.sh passes on /usr" 'cd myna-shot && LIVE_CHECK_PYTHON=/usr/bin/python3 timeout 300 ./live-check.sh /usr > out/live-check.log 2>&1; rc=$?; tail -5 out/live-check.log; exit $rc'
on 'systemctl --user start myna-text.socket myna-piper.socket myna-desktop.service' >/dev/null

echo "-- 3. a toggle dictates through IBus"
assert_on "the daemon runs as the packaged unit" 'systemctl --user is-active myna-desktop.service'
assert_dict "the daemon is idle" 'wait_until 20 dictation_state_is idle'
assert_dict "the fake family answers alone" \
    'systemctl --user start myna-server@fake.socket && daemon_restart'
assert_dict "the virtual microphone is made the default source" 'mic_make_default'
dict 'mic_start myna-shot/speech.wav'
assert_dict "the daemon logs at the debug tier" 'daemon_debug on'
assert_dict "the field app is up" 'field_start'
assert_dict "the virtual keyboard is up" 'keys_start'
dict 'key escape'
assert_dict "the field is focused and the window active" 'field_focus plain'
assert_dict "the field starts empty" 'field_clear'
dict dictation_toggle
assert_dict "recording" 'wait_until 20 dictation_state_is recording'
assert_dict "the first segment lands while recording" "wait_until 10 field_is plain '$FIRST'"

echo "-- 4. the whole transcript"
dict dictation_toggle
assert_dict "idle after the stop" 'wait_until 10 dictation_state_is idle'
assert_dict "the whole transcript is in the field" "wait_until 10 field_is plain '$FULL'"
evidence 3

echo "-- 5. the command line"
assert_on "myna status sees the daemon" 'myna status --json | jq -e ".daemon.reachable == true"'
assert_on "myna devices lists the virtual microphone" 'myna devices | grep -q myna-e2e-mic'
assert_on "myna models finds the text provider and the speech provider" \
    'out=$(myna models); echo "$out" | grep -q "^text.*myna-text" && echo "$out" | grep -q "^speech.*myna-fake"'
assert_on "the Numbers step turns words into digits" \
    'echo "i have twenty three apples" | myna process --setup clean-and-tidy --language en 2>/dev/null | grep -q "23 apples"'
assert_on "transcribe a file through the fake family" 'myna transcribe myna-shot/speech.wav 2>/dev/null | grep -qi "quick brown fox"'
assert_on "transcribe --json carries the text" 'myna transcribe myna-shot/speech.wav --json 2>/dev/null | jq -e "(.text // \"\") | test(\"fox\"; \"i\")"'
assert_on "config writes a key, and reset restores it" \
    'myna config set captions-fade-on-pause false && [ "$(myna config get captions-fade-on-pause --json | jq -r .entry.value)" = false ] \
    && myna config reset captions-fade-on-pause'
assert_on "no unit failed" '[ -z "$(systemctl --user --failed --no-legend)" ] || { systemctl --user --failed --no-pager; exit 1; }'

HOSTED=''
case $DESKTOP in xubuntu) HOSTED=x11 ;; kde) HOSTED=layer-shell ;; esac
if [ -n "$HOSTED" ]; then
    echo "-- 6. the pill, drawn by the host myna-config autostarts"
    dict 'mic_stop' >/dev/null 2>&1
    assert_dict "the HUD host started with the session" 'pgrep -u "$USER" -x myna-hud-host'
    assert_dict "the host's binary is the packaged one" \
        '[ "$(readlink /proc/$(pgrep -u "$USER" -xo myna-hud-host)/exe)" = /usr/libexec/myna-config/myna-hud-host ]'
    assert_dict "the HUD runs as the session's kind of host ($HOSTED)" "wait_until 30 hud_host_kind_is $HOSTED"
    dict journal_mark
    dict 'daemon_restart'
    assert_dict "the HUD registered with the new daemon" 'wait_until 30 hud_registered'
    dict 'mic_start myna-shot/speech.wav'
    assert_dict "the field is focused afresh" 'field_clear; field_focus other && field_focus plain'
    dict dictation_toggle
    assert_dict "recording" 'wait_until 20 dictation_state_is recording'
    assert_dict "the first segment lands" "wait_until 10 field_is plain '$FIRST'"
    assert_dict "the pill shows while listening" 'wait_until 10 pill_shows'
    dict dictation_toggle
    assert_dict "idle after the stop" 'wait_until 10 dictation_state_is idle'
    assert_dict "the HUD logged no GTK critical" '! grep -q CRITICAL "$HOME/myna-shot/out/hud-host.log" 2>/dev/null'
else
    echo "-- 6. the HUD: the Shell extension myna-config ships, on a fresh login"
UUID=myna-shell@canonical.com
assert_on "the extension is in the shared extensions directory" "test -s /usr/share/gnome/gnome-shell/extensions/$UUID/metadata.json"
assert_on "no snap path in the extension's metadata" "! grep -q snap /usr/share/gnome/gnome-shell/extensions/$UUID/metadata.json"
dict 'mic_stop' >/dev/null 2>&1
gnome_relogin "['$UUID']"
assert_on "the Shell reports the extension active (state 1)" "[ \"\$($EXTENSION_INFO | grep -o \"'state': <[0-9.]*>\" | grep -o '[0-9]' | head -1)\" = 1 ]"
dict journal_mark
assert_dict "the fake family answers alone" 'systemctl --user start myna-server@fake.socket && daemon_restart'
assert_dict "the extension registered with the daemon" 'wait_until 30 hud_registered'
assert_dict "the virtual microphone is the default source" 'mic_make_default && default_source_is myna-e2e-mic'
dict 'mic_start myna-shot/speech.wav'
assert_dict "the virtual keyboard is up" 'keys_start'
dict 'key escape'
assert_dict "the field app is up" 'field_start'
assert_dict "the field is focused" 'field_focus plain'
dict dictation_toggle
assert_dict "recording" 'wait_until 20 dictation_state_is recording'
assert_dict "the first segment lands" "wait_until 10 field_is plain '$FIRST'"
session_shot recording
dict dictation_toggle
assert_dict "idle after the stop" 'wait_until 10 dictation_state_is idle'
assert_dict "the whole transcript is in the field" "wait_until 10 field_is plain '$FULL'"
assert_on "the extension is still active" "[ \"\$($EXTENSION_INFO | grep -o \"'state': <[0-9.]*>\" | grep -o '[0-9]' | head -1)\" = 1 ]"
dict 'mic_stop' >/dev/null 2>&1
fi

suite_status
