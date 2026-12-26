#!/usr/bin/env bash
# snapshot: dictation
# shard: 1
# myna: store
# backends: store
# opt-in
# requires: E2E_MYNA_SNAP E2E_MYNA_DEB
# A user's state through an upgrade to the tree: the store's myna and backends
# (what the image holds, as the last publish left them) used for real, then
# the tree's myna snap sideloaded over it and the tree's myna-config deb
# installed, as an upgrade a person runs by hand. Nothing is published and
# nothing is channel-released: the store half is the image's, the new half is
# E2E_MYNA_SNAP and E2E_MYNA_DEB. (upgrade.sh proves the store's refresh of a
# released candidate, which a sideload cannot; this proves the data.)
#
#   1. the store's myna is the one installed; the settings of the released
#      keys, a vocabulary, a chosen speech model and a custom setup (active)
#      are written as Settings does, and one dictation is made so the store's
#      daemon writes a history line
#   2. the snap and the deb go in with no stdin, in one go, and no prompt
#      (pkexec, polkit, a dialog) appears
#   3. every key reads back the same, from the keyfile and from the new
#      daemon; the history is a prefix of the new one; the custom setup is
#      still there and active; the connections are as before
#   4. a dictation through the custom setup lands in the field, and the new
#      daemon appends to the same history; Settings opens straight onto its
#      main window (no onboarding) and lists the custom setup
# shellcheck disable=SC2016 # the commands expand in the VM
set -uo pipefail
# shellcheck source=e2e-tests/suites/lib.sh
source "$(dirname "$0")/lib.sh"

REPO=$(git -C "$(dirname "$0")" rev-parse --show-toplevel)
LIB='. myna-shot/dictation-lib.sh'
FULL="The quick brown fox jumps over the lazy dog."
STORE='$HOME/snap/myna/common/.config/glib-2.0/settings/keyfile'
HISTORY='$HOME/snap/myna/common/.config/glib-2.0/settings/history.jsonl'
EDIT="python3 -I myna-shot/graphs-edit.py $STORE"
GRAPH='{"id":"dict-upgrade","name":"Upgrade survivor","kind":"dictation","source":{"kind":"default-mic"},"steps":[{"task":"text.numbers"}],"outputs":[{"sink":{"kind":"type"}}]}'

dict() { on "$LIB; $1"; }
assert_dict() { # description command
    if dict "$2" >/dev/null 2>&1; then echo "PASS: $1"; else echo "FAIL: $1"; FAILED=1; fi
}
cfg() { printf 'myna.config get %s --json | jq -r .entry.value' "$1"; }

on 'mkdir -p myna-shot/out'
lxc file push --uid 1000 --gid 1000 "$REPO/tests/spread/adapter-smoke/fixture.wav" "$VM/home/ubuntu/myna-shot/speech.wav"

echo "-- 1. the store's myna, with a user's state"
assert_on "precondition: myna is the store's" "snap list myna | awk 'NR == 2 && \$3 !~ /^x/' | grep -q ."
assert_on "precondition: the daemon is idle" "$LIB; wait_until 20 dictation_state_is idle"
OLDREV=$(on "snap list myna | awk 'NR == 2 {print \$3}'")
echo "store revision: $OLDREV"
CONNECTIONS_BEFORE=$(on 'snap connections myna | sort')
BACKEND=$(on 'snap connections myna | sed -n "s/^.*myna:backend[[:space:]]\+\(myna-[a-z-]*\):provider.*$/\1/p"')
echo "backend: $BACKEND"
assert_on "the released keys, the vocabulary, a chosen model, a custom setup and history are stored" \
    "$EDIT set sounds false set sound-set \"'hum'\" set streaming-mode \"'batch'\" set language \"'en'\" \
     set hud-style \"'vumeter'\" set silence-timeout 'uint32 45' \
     set vocabulary \"['Kubernetes', 'Canonical', 'Myna']\" set processing-history true \
     set speech-model \"'$BACKEND'\" add '$GRAPH' set active-dictation-graph \"'dict-upgrade'\""
assert_on "the store's daemon is restarted onto them" 'systemctl --user restart snap.myna.myna.service'
assert_on "the daemon is idle again" "$LIB; wait_until 30 dictation_state_is idle"
assert_on "the virtual microphone is made the default source" "$LIB; mic_make_default"
dict 'mic_start myna-shot/speech.wav'
assert_dict "the virtual keyboard is up" 'keys_start'
dict 'key escape'
assert_dict "the field app is up" 'field_start'
assert_dict "the field is focused and the window active" 'field_focus plain'
dict dictation_toggle
assert_dict "recording" 'wait_until 20 dictation_state_is recording'
dict dictation_toggle
assert_dict "idle after the stop" 'wait_until 10 dictation_state_is idle'
assert_dict "the store's daemon typed the whole transcript" "wait_until 10 field_is plain '$FULL'"
assert_soon "the store's daemon wrote a history line" "test -s $HISTORY"
on "cp $STORE myna-shot/out/keyfile-before; cp $HISTORY myna-shot/out/history-before; wc -l < $HISTORY" 2>&1 | sed 's/^/history lines before: /'
assert_on "the keyfile holds what was written" "grep -q \"^vocabulary=\\['Kubernetes', 'Canonical', 'Myna'\\]\" $STORE && grep -q '^silence-timeout=uint32 45' $STORE"

echo "-- 2. the tree's snap and deb go in, with no one to answer"
lxc file push "$E2E_MYNA_SNAP" "$VM/root/myna.snap"
lxc file push "$E2E_MYNA_DEB" "$VM/root/myna-config.deb"
dict 'mic_stop' >/dev/null 2>&1
on 'systemctl --user stop snap.myna.myna.service; pkill -x myna-hud || true; pkill -x myna-hud-host || true' >/dev/null 2>&1
# A prompt would be a process of a prompt: watch for one while it installs.
on 'rm -f myna-shot/out/prompts.log; ( for _ in $(seq 600); do pgrep -ax "pkexec|zenity|gnome-software|update-manager|polkit-gnome-authentication-agent-1" >> myna-shot/out/prompts.log; sleep 0.5; done ) >/dev/null 2>&1 & echo $! > myna-shot/out/prompt-watch.pid'
if lxc exec "$VM" -- timeout 600 snap install --dangerous /root/myna.snap </dev/null >/dev/null 2>&1; then
    echo "PASS: the tree's snap refreshes the store's with no prompt"
else
    echo "FAIL: the tree's snap did not install over the store's"; FAILED=1
fi
assert_apt "the tree's myna-config deb installs with its dependencies" /root/myna-config.deb
on 'systemctl --user start snap.myna.myna.service' >/dev/null 2>&1
on 'kill "$(cat myna-shot/out/prompt-watch.pid)" 2>/dev/null; true' >/dev/null 2>&1
assert_on "no prompt, polkit agent or software centre appeared" '[ ! -s myna-shot/out/prompts.log ]'
assert_on "myna is now the tree's sideload (not the store's)" "snap list myna | awk 'NR == 2 && \$3 ~ /^x/' | grep -q ."
assert_on "the connections are as before" "[ \"\$(snap connections myna | sort)\" = '$(printf '%s' "$CONNECTIONS_BEFORE" | sed "s/'/'\\\\''/g")' ]"

echo "-- 3. the state, read by the new daemon"
assert_dict "the new daemon is idle" 'wait_until 60 dictation_state_is idle'
for key in sounds sound-set streaming-mode language hud-style silence-timeout vocabulary processing-history speech-model active-dictation-graph; do
    assert_on "the keyfile still holds $key as written" \
        "line=\$(grep '^$key=' myna-shot/out/keyfile-before) && grep -qxF \"\$line\" $STORE"
done
assert_on "the custom setup is still stored" "python3 -I myna-shot/graphs-edit.py $STORE list | grep -qx dict-upgrade"
assert_on "the new daemon reads the vocabulary" "$(cfg vocabulary) | grep -q Kubernetes"
assert_on "the new daemon reads the silence timeout" "[ \"\$($(cfg silence-timeout))\" = 45 ]"
assert_on "the new daemon reads the sound set" "[ \"\$($(cfg sound-set))\" = hum ]"
assert_on "the history of the store's daemon is a prefix of the file" \
    "n=\$(wc -c < myna-shot/out/history-before); head -c \$n $HISTORY | cmp -s - myna-shot/out/history-before"

echo "-- 4. a dictation, and Settings"
assert_on "the virtual microphone is the default source" "$LIB; mic_make_default"
dict 'mic_start myna-shot/speech.wav'
assert_dict "the field is focused and the window active" 'field_focus plain'
assert_dict "the field starts empty" 'field_clear'
# The first dictation after an upgrade is a person's: it may not stall. Both
# waits are bounded at 10 s and their real lengths are printed.
now() { date +%s.%N; }
within() { # DESCRIPTION SECONDS START END: PASS when END - START <= SECONDS
    local took
    took=$(python3 -I -c "print(f'{$4 - $3:.1f}')")
    if python3 -I -c "import sys; sys.exit(0 if $4 - $3 <= $2 else 1)"; then
        echo "PASS: $1 (${took} s, bound $2 s)"
    else
        echo "FAIL: $1 (${took} s, bound $2 s)"; FAILED=1
    fi
}
t0=$(now)
dict dictation_toggle
dict 'wait_until 90 dictation_state_is recording' >/dev/null 2>&1
t1=$(now)
within "the new daemon is recording after the press" 10 "$t0" "$t1"
sleep 3
dict dictation_toggle
t2=$(now)
dict 'heard() { field_get plain | grep -qiE "quick brown fox.*lazy dog"; }; wait_until 90 heard' >/dev/null 2>&1
t3=$(now)
# The custom setup's Numbers step and the vocabulary may touch the words; the
# clip's own are what must arrive.
assert_dict "the new daemon typed the clip's words through the custom setup" \
    'field_get plain | grep -qiE "quick brown fox.*lazy dog"'
within "the words are in the field after the stop" 10 "$t2" "$t3"
assert_dict "idle after the stop" 'wait_until 20 dictation_state_is idle'
assert_soon "the new daemon appended to the same history" \
    "[ \$(wc -l < $HISTORY) -gt \$(wc -l < myna-shot/out/history-before) ]"
dict 'mic_stop' >/dev/null 2>&1
assert_apt "gdb is there for Settings' critical trap" gdb
on 'cp /usr/bin/myna-config myna-shot/myna-config' >/dev/null 2>&1
S=shots/upgrade-state
# The custom setup must be in the window the moment it is up, as a user who
# opens Settings right after an upgrade expects: the wait is bounded (5 s past
# the window) and its length is printed, never absorbed.
SHOT='MYNA_CATCH_CRITICAL=1 myna-shot/shot.sh --display '$SHOT_DISPLAY
LISTED=$(on "$SHOT waitfor:'Add Setup' within:20:'Upgrade survivor' shot:$S/01-settings.png 2>&1")
echo "$LISTED" | grep -a "within:" || echo "settings output: $(tail -5 <<<"$LISTED")"
secs=$(sed -n 's/.*showed after \([0-9.]*\) s.*/\1/p' <<<"$LISTED" | head -1)
if [ -n "$secs" ] && python3 -I -c "import sys; sys.exit(0 if $secs <= 5 else 1)"; then
    echo "PASS: Settings lists the custom setup ${secs} s after its window"
else
    echo "FAIL: Settings lists the custom setup ${secs:-never} s after its window (bound 5 s)"; FAILED=1
    on "$SHOT waitfor:'Add Setup' dump 2>&1 | head -60" | sed 's/^/    /'
    on "grep -c dict-upgrade $STORE; tail -n 5 myna-shot/out/app.log" 2>&1 | sed 's/^/    /'
fi
if on "$SHOT waitfor:'Add Setup' dump 2>&1" | grep -qiE "welcome|get started|set up myna|install a model"; then
    echo "FAIL: Settings opened an onboarding or install prompt"; FAILED=1
else
    echo "PASS: Settings shows no onboarding"
fi
assert_on "Settings logged no GTK critical and ran no pkexec" \
    '! ls myna-shot/out/critical-backtrace-*.txt >/dev/null 2>&1 && ! grep -qiE "pkexec" myna-shot/out/app.log'

suite_status
