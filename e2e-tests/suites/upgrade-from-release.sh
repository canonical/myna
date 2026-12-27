#!/usr/bin/env bash
# snapshot: dictation
# shard: 1
# myna: store
# backends: store
# opt-in
# requires: E2E_UPGRADE_FROM_RELEASE E2E_MYNA_SNAP E2E_MYNA_DEB E2E_PARAKEET_SNAP E2E_PARAKEET_COMP
# A user's state through an upgrade from the last release, v0.3.3, to the
# tree. upgrade-state starts from the image's store revisions (current edge),
# which carry every setting, graph and history format added since; a stable
# user comes from v0.3.3 and has none of those. The image's myna and its
# connected backend are put back to the revisions v0.3.3 published (amd64,
# snaps.yml run 44358128255 on the tag), the keys that release knew are
# written, one dictation is made, and the tree's snap and deb go over them.
#
#   1. myna and Parakeet are v0.3.3's (Parakeet with its model component,
#      from the store, as the connected backend); sounds, language,
#      silence-timeout and the vocabulary are written as that release's
#      Settings does; real words are typed by that daemon
#   2. the tree's snap and deb, and the tree's Parakeet with its component
#      (the backends artifact), go in with no stdin, and no prompt appears
#   3. every key reads back the same, from the keyfile and from the new
#      daemon; the connections are as before; no setup, history or processing
#      key appeared that the person did not ask for
#   4. a dictation lands in the field through the new daemon within the same
#      bounds as upgrade-state, and Settings opens onto its main window
# Opt-in: E2E_UPGRADE_FROM_RELEASE=1, which e2e.yml sets for a dispatch that
# names the suite and for the Sunday nightly; .kb/releasing.md has it before
# a tag. It downloads v0.3.3's Parakeet and model (about 40 s) and runs
# about 3.5 minutes beside the shard's other suites.
# shellcheck disable=SC2016 # the commands expand in the VM
set -uo pipefail
# shellcheck source=e2e-tests/suites/lib.sh
source "$(dirname "$0")/lib.sh"

REPO=$(git -C "$(dirname "$0")" rev-parse --show-toplevel)
LIB='. myna-shot/dictation-lib.sh'
STORE='$HOME/snap/myna/common/.config/glib-2.0/settings/keyfile'
EDIT="python3 -I myna-shot/graphs-edit.py $STORE"
# What v0.3.3 published on amd64 (the store revision of each snap).
RELEASED="myna=45 myna-parakeet=30 myna-whisper=29 myna-funasr=29 myna-nemotron=7 myna-indicconformer=3"

dict() { on "$LIB; $1"; }
assert_dict() { # description command
    if dict "$2" >/dev/null 2>&1; then echo "PASS: $1"; else echo "FAIL: $1"; FAILED=1; fi
}
cfg() { printf 'myna.config get %s --json | jq -r .entry.value' "$1"; }
revision_of() { # SNAP: the revision the release published, or nothing
    local pair
    for pair in $RELEASED; do [ "${pair%%=*}" = "$1" ] && echo "${pair#*=}"; done
}

# speak: one dictation as a person does it: the press, the sentence through
# the virtual microphone once recording, a pause, the stop.
speak() {
    dict dictation_toggle
    assert_dict "recording" 'dictation_await_recording 60'
    dict 'sleep 1'
    assert_dict "the sentence played" 'timeout 120 pw-cat --playback --target $MIC_SINK myna-shot/en-sentence.wav'
    dict 'sleep 2'
    dict dictation_toggle
}
# said: the sentence is in the field, or what is there instead, for the log.
said() { # DESCRIPTION SECONDS
    dict "heard() { field_get plain | grep -qiE 'quick brown fox.*lazy dog'; }; wait_until $2 heard" >/dev/null 2>&1
    assert_dict "$1" 'field_get plain | grep -qiE "quick brown fox.*lazy dog"'
    echo "typed: $(dict 'field_get plain' 2>&1 | head -c 300)"
}

on 'mkdir -p myna-shot/out'
lxc file push --uid 1000 --gid 1000 "$REPO/e2e-tests/tools/en-sentence.wav" "$VM/home/ubuntu/myna-shot/en-sentence.wav"

echo "-- 1. v0.3.3's myna and backend, with a user's state"
assert_on "precondition: myna is the store's" "snap list myna | awk 'NR == 2 && \$3 !~ /^x/' | grep -q ."
assert_on "precondition: the daemon is idle" "$LIB; wait_until 20 dictation_state_is idle"
BACKEND=$(on 'snap connections myna | sed -n "s/^.*myna:backend[[:space:]]\+\(myna-[a-z-]*\):provider.*$/\1/p"')
echo "backend: $BACKEND"
on 'systemctl --user stop snap.myna.myna.service; pkill -x myna-hud || true; pkill -x myna-hud-host || true' >/dev/null 2>&1
for snap in myna $BACKEND; do
    rev=$(revision_of "$snap")
    # The image's connected backend may be the tree's fake, which no release published.
    [ -n "$rev" ] || { echo "NOTE: $snap is no released snap; left as it is"; continue; }
    if on "sudo snap refresh $snap --revision=$rev" >/dev/null 2>&1; then
        echo "PASS: $snap is put back to the released revision $rev"
    else
        echo "FAIL: $snap is put back to the released revision $rev"; FAILED=1
        on 'snap changes | tail -3; snap tasks --last=refresh | head -20' || true
    fi
    on "sudo snap refresh --hold $snap" >/dev/null 2>&1 || true
done
assert_on "myna is v0.3.3's" "snap list myna | awk 'NR == 2 {print \$2}' | grep -q '^0\.3\.3'"

echo "-- 1b. v0.3.3's Parakeet and its model, from the store, as the backend"
REL_COMP=model-parakeet-int8
PREV=$(revision_of myna-parakeet)
on 'sudo snap disconnect myna:backend' >/dev/null 2>&1 || true
on 'sudo snap remove --purge myna-parakeet' >/dev/null 2>&1 || true
if on "sudo snap install myna-parakeet+$REL_COMP --revision=$PREV" >/dev/null 2>&1 \
    || { on "sudo snap install myna-parakeet --revision=$PREV && sudo snap install myna-parakeet+$REL_COMP" >/dev/null 2>&1; }; then
    echo "PASS: myna-parakeet $PREV and its $REL_COMP component install from the store"
else
    echo "FAIL: myna-parakeet $PREV and its $REL_COMP component install from the store"; FAILED=1
    on 'snap changes | tail -3; snap tasks --last=install | head -20' || true
fi
on 'sudo snap refresh --hold myna-parakeet' >/dev/null 2>&1 || true
assert_on "the model component is installed" "snap components myna-parakeet | awk '\$1 == \"myna-parakeet+$REL_COMP\" && \$2 == \"installed\"' | grep -q ."
on 'sudo snap connect myna:backend myna-parakeet:provider' >/dev/null 2>&1 || true
assert_on "Parakeet is myna's backend" 'snap connections myna | grep -q "myna:backend.*myna-parakeet:provider"'
assert_soon "Parakeet's server runs" 'systemctl is-active snap.myna-parakeet.server.service'
CONNECTIONS_BEFORE=$(on 'snap connections myna | sort')
on 'systemctl --user start snap.myna.myna.service' >/dev/null 2>&1
assert_on "v0.3.3's daemon is idle" "$LIB; wait_until 60 dictation_state_is idle"
assert_on "the released keys are stored" \
    "$EDIT set sounds false set language \"'en'\" set silence-timeout 'uint32 45' \
     set vocabulary \"['Kubernetes', 'Canonical', 'Myna']\""
assert_on "v0.3.3's daemon is restarted onto them" 'systemctl --user restart snap.myna.myna.service'
assert_on "the daemon is idle again" "$LIB; wait_until 60 dictation_state_is idle"
assert_on "the virtual microphone is made the default source" "$LIB; mic_make_default"
assert_dict "the virtual keyboard is up" 'keys_start'
dict 'key escape'
assert_dict "the field app is up" 'field_start'
assert_dict "the field is focused and the window active" 'field_focus plain'
speak
assert_dict "idle after the stop" 'wait_until 120 dictation_state_is idle'
said "v0.3.3's daemon with Parakeet typed the sentence" 120
dict "field_get plain > myna-shot/out/typed-before" || true
on "cp $STORE myna-shot/out/keyfile-before" || true
assert_on "the keyfile holds what was written" "grep -q \"^vocabulary=\\['Kubernetes', 'Canonical', 'Myna'\\]\" $STORE && grep -q '^silence-timeout=uint32 45' $STORE"

echo "-- 2. the tree's snap and deb go in, with no one to answer"
lxc file push "$E2E_MYNA_SNAP" "$VM/root/myna.snap"
lxc file push "$E2E_MYNA_DEB" "$VM/root/myna-config.deb"
on 'systemctl --user stop snap.myna.myna.service; pkill -x myna-hud || true; pkill -x myna-hud-host || true' >/dev/null 2>&1
on 'rm -f myna-shot/out/prompts.log; ( for _ in $(seq 600); do pgrep -ax "pkexec|zenity|gnome-software|update-manager|polkit-gnome-authentication-agent-1" >> myna-shot/out/prompts.log; sleep 0.5; done ) >/dev/null 2>&1 & echo $! > myna-shot/out/prompt-watch.pid'
if lxc exec "$VM" -- timeout 600 snap install --dangerous /root/myna.snap </dev/null >/dev/null 2>&1; then
    echo "PASS: the tree's snap refreshes v0.3.3's with no prompt"
else
    echo "FAIL: the tree's snap did not install over v0.3.3's"; FAILED=1
    on 'snap changes | tail -3; snap tasks --last=install | head -20' || true
fi
# The tree's Parakeet over the released one: the build and the component the
# backends artifact carries, as run-suite.sh's sideload_backend puts them in.
SHARE=$(mktemp -d)
ln -f "$E2E_PARAKEET_SNAP" "$SHARE/myna-parakeet.snap" 2>/dev/null || cp "$E2E_PARAKEET_SNAP" "$SHARE/myna-parakeet.snap"
COMPFILE=''
for x in $E2E_PARAKEET_COMP; do
    [ "$(unsquashfs -cat "$x" meta/component.yaml | sed -n 's/^component: *//p')" = "myna-parakeet+$REL_COMP" ] || continue
    ln -f "$x" "$SHARE/myna-parakeet+$REL_COMP.comp" 2>/dev/null || cp "$x" "$SHARE/myna-parakeet+$REL_COMP.comp"
    COMPFILE=/mnt/sideload/myna-parakeet+$REL_COMP.comp
done
if [ -z "$COMPFILE" ]; then
    echo "FAIL: no myna-parakeet+$REL_COMP component among E2E_PARAKEET_COMP"; FAILED=1
fi
lxc config device add "$VM" sideload disk source="$SHARE" path=/mnt/sideload readonly=true
if lxc exec "$VM" -- timeout 900 snap install --dangerous /mnt/sideload/myna-parakeet.snap $COMPFILE </dev/null >/dev/null 2>&1; then
    echo "PASS: the tree's Parakeet and its component refresh the released ones with no prompt"
else
    echo "FAIL: the tree's Parakeet did not install over the released one"; FAILED=1
    on 'snap changes | tail -3; snap tasks --last=install | head -20' || true
fi
lxc config device remove "$VM" sideload
rm -r "${SHARE:?}"
for grant in hardware-observe system-observe; do
    lxc exec "$VM" -- snap connections myna-parakeet </dev/null \
        | awk -v g="$grant" '$1 == g && $3 == "-" { print $2 }' \
        | while read -r plug; do lxc exec "$VM" -- snap connect "$plug" </dev/null; done
done
assert_on "the model component is installed beside the tree's Parakeet" "snap components myna-parakeet | awk '\$1 == \"myna-parakeet+$REL_COMP\" && \$2 == \"installed\"' | grep -q ."
assert_on "myna-parakeet is now the tree's sideload" "snap list myna-parakeet | awk 'NR == 2 && \$3 ~ /^x/' | grep -q ."
assert_apt "the tree's myna-config deb installs with its dependencies" /root/myna-config.deb
on 'systemctl --user start snap.myna.myna.service' >/dev/null 2>&1
on 'kill "$(cat myna-shot/out/prompt-watch.pid)" 2>/dev/null; true' >/dev/null 2>&1
assert_on "no prompt, polkit agent or software centre appeared" '[ ! -s myna-shot/out/prompts.log ]'
assert_on "myna is now the tree's sideload (not the store's)" "snap list myna | awk 'NR == 2 && \$3 ~ /^x/' | grep -q ."
assert_on "the tree's daemon still has Parakeet as its backend" 'snap connections myna | grep -q "myna:backend.*myna-parakeet:provider"'
assert_soon "the tree's Parakeet's server runs" 'systemctl is-active snap.myna-parakeet.server.service'
AFTER=$(on 'snap connections myna | sort')
echo "connections before the upgrade:"; echo "$CONNECTIONS_BEFORE" | while IFS= read -r l; do echo "    $l"; done
echo "connections after the upgrade:"; echo "$AFTER" | while IFS= read -r l; do echo "    $l"; done
LOST=$(comm -23 <(echo "$CONNECTIONS_BEFORE") <(echo "$AFTER"))
if [ -z "$LOST" ]; then
    echo "PASS: every connection v0.3.3 had is still there"
else
    echo "FAIL: connections lost in the upgrade:"; echo "$LOST" | while IFS= read -r l; do echo "    $l"; done; FAILED=1
fi

echo "-- 3. the state, read by the new daemon"
assert_dict "the new daemon is idle" 'wait_until 60 dictation_state_is idle'
for key in sounds language silence-timeout vocabulary; do
    assert_on "the keyfile still holds $key as written" \
        "line=\$(grep '^$key=' myna-shot/out/keyfile-before) && grep -qxF \"\$line\" $STORE"
done
assert_on "the new daemon reads the vocabulary" "$(cfg vocabulary) | grep -q Kubernetes"
assert_on "the new daemon reads the silence timeout" "[ \"\$($(cfg silence-timeout))\" = 45 ]"
assert_on "the new daemon reads the language" "[ \"\$($(cfg language))\" = en ]"
assert_on "no stored setup appeared that the person never made" \
    "[ -z \"\$(python3 -I myna-shot/graphs-edit.py $STORE list)\" ]"

echo "-- 4. a dictation, and Settings"
assert_on "the virtual microphone is the default source" "$LIB; mic_make_default"
assert_dict "the field is focused and the window active" 'field_focus plain'
assert_dict "the field starts empty" 'field_clear'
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
dict 'sleep 1'
assert_dict "the sentence played" 'timeout 120 pw-cat --playback --target $MIC_SINK myna-shot/en-sentence.wav'
dict 'sleep 2'
dict dictation_toggle
t2=$(now)
said "the tree's daemon with the tree's Parakeet typed the sentence" 120
t3=$(now)
within "the words are in the field after the stop (the model loads cold)" 90 "$t2" "$t3"
assert_dict "idle after the stop" 'wait_until 20 dictation_state_is idle'
assert_apt "gdb is there for Settings' critical trap" gdb
on 'cp /usr/bin/myna-config myna-shot/myna-config' >/dev/null 2>&1
S=shots/upgrade-from-release
SHOT='MYNA_CATCH_CRITICAL=1 myna-shot/shot.sh --display '$SHOT_DISPLAY
on "$SHOT waitfor:'Add Setup' shot:$S/01-settings.png 2>&1" | tail -3 | sed 's/^/settings: /'
if on "$SHOT waitfor:'Add Setup' dump 2>&1" | grep -qiE "welcome|get started|set up myna|install a model"; then
    echo "FAIL: Settings opened an onboarding or install prompt"; FAILED=1
else
    echo "PASS: Settings shows no onboarding"
fi
assert_on "Settings logged no GTK critical and ran no pkexec" \
    '! ls myna-shot/out/critical-backtrace-*.txt >/dev/null 2>&1 && ! grep -qiE "pkexec" myna-shot/out/app.log'
dict "journalctl --user -u snap.myna.myna.service --no-pager -o short-precise > myna-shot/out/daemon.log" || true
on 'snap changes > myna-shot/out/snap-changes.txt' || true

suite_status
