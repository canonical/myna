#!/usr/bin/env bash
# snapshot: rig
# shard: 3
# opt-in
# requires: E2E_SOAK
# One long dictation through the real daemon, on the tree's Parakeet with the
# Clean and tidy setup (the tree's myna-text beside it), and every ten seconds
# the resources of everything it runs: RSS and PSS, CPU time, open files and
# threads of the daemon, the HUD and its host, the Parakeet server, myna-text,
# PipeWire, WirePlumber, IBus and the GNOME shell, and the daemon's own State.
# Opt-in: E2E_SOAK=1 (CI shards never set it). E2E_SOAK_MINUTES sets the
# length (default 20); the 2-minute smoke run (E2E_SOAK_MINUTES=2) checks the
# suite itself and gates no slope, which needs 10 minutes.
#
#   0. the rig: the tree's myna-text connected beside Parakeet, Clean and
#      tidy (the shipped setup) active, a virtual microphone looping
#      public-domain read speech (the clip with natural pauses of 2.5 to
#      5.5 s, and a little room noise in them), the field app, the HUD
#   0b. a 15 s dictation, whose history proves Clean and tidy ran on Parakeet;
#      then the record is switched off (it is, as shipped; E2E_SOAK_HISTORY=1
#      keeps it on, which makes the daemon hold the press's audio)
#   1. the dictation: Toggle, then the sampler (tools/soak-sample.py, root in
#      the VM) writes out/soak.csv and out/soak-state.csv until the time is
#      up; a second Toggle ends it
#   2. tools/soak-report.py reads them, writes out/soak.svg and fails on a
#      process that restarted, steady RSS, fd or thread growth over the last
#      15 minutes, a jump to a new level, a dictation that ended early or
#      whose tail (the last minute of audio) never reached the field
#   3. the daemon logged no lost audio
#
# The clip's words are matched, not a sentence: the transcript is the model's.
# shellcheck disable=SC2016 # the assertions expand in the VM
set -uo pipefail
# shellcheck source=e2e-tests/suites/lib.sh
source "$(dirname "$0")/lib.sh"

REPO=$(git -C "$(dirname "$0")" rev-parse --show-toplevel)
LIB='. myna-shot/dictation-lib.sh'
# shellcheck disable=SC2016 # expands in the VM
STORE='$HOME/snap/myna/common/.config/glib-2.0/settings/keyfile'
# shellcheck disable=SC2016 # expands in the VM
HISTORY='$HOME/snap/myna/common/.config/glib-2.0/settings/history.jsonl'
EDIT="python3 -I myna-shot/graphs-edit.py $STORE"
CLEAN='{"id":"clean-and-tidy","name":"Clean and tidy","kind":"dictation","steps":[{"task":"text.cleanup","on":true,"params":{}},{"task":"text.numbers","on":true,"params":{}},{"task":"text.punctuation","on":true,"params":{}}],"outputs":[{"sink":{"kind":"type"}}]}'
MODELS='gdbus call --session --dest com.canonical.Myna.Dictation --object-path /com/canonical/Myna/Dictation --method org.freedesktop.DBus.Properties.Get com.canonical.Myna.Dictation TextModels'
MINUTES=${E2E_SOAK_MINUTES:-20}
SECONDS_TOTAL=$((MINUTES * 60))
OUT=myna-shot/out

dict() { on "$LIB; $1"; }
assert_dict() { # description command
    if dict "$2" >/dev/null 2>&1; then echo "PASS: $1"; else echo "FAIL: $1"; FAILED=1; fi
}
step() { echo "-- $1. $2"; }
evidence() {
    dict "cd $OUT
        cp field.json field-$1.json 2>/dev/null
        snap connections myna > connections.txt 2>&1
        ps -eo pid,user,comm,args > ps-$1.txt 2>&1
        cp $HISTORY history-$1.jsonl 2>/dev/null
        journalctl --user -u snap.myna.myna.service --no-pager -o short-precise > daemon.log 2>&1
        true" >/dev/null 2>&1
    return 0
}

step 0 "the rig: myna-text beside Parakeet, a looping microphone, the field app, the HUD"
if [ -z "${E2E_TEXT_SNAP:-}" ]; then
    echo "FAIL: E2E_TEXT_SNAP names the tree's myna-text, which Clean and tidy needs"
    exit 1
fi
on "mkdir -p $OUT"
lxc file push --uid 1000 --gid 1000 "$REPO/tests/spread/adapter-smoke/fixture.wav" \
    "$VM/home/ubuntu/myna-shot/clip.wav"
# The clip (public-domain read speech) five times a cycle, with pauses of
# different lengths and a little room noise in them: dictating, not a loop.
on 'python3 -I - <<PY
import random, wave
src = wave.open("myna-shot/clip.wav")
params, clip = src.getparams(), src.readframes(src.getnframes())
rate = src.getframerate()
random.seed(7)
def pause(seconds):
    return b"".join(random.randint(-40, 40).to_bytes(2, "little", signed=True) for _ in range(int(seconds * rate)))
out = wave.open("myna-shot/speech.wav", "wb")
out.setparams(params)
for gap in (3.0, 5.5, 2.5, 4.0, 3.5):
    out.writeframes(clip + pause(gap))
out.close()
PY'
# shellcheck disable=SC2016 # expands in the VM
assert_on "the speech track is longer than the clip" \
    '[ "$(stat -c %s myna-shot/speech.wav)" -gt $((5 * $(stat -c %s myna-shot/clip.wav))) ]'

lxc file push "$E2E_TEXT_SNAP" "$VM/root/myna-text.snap"
comp=''
if [ -n "${E2E_TEXT_COMP:-}" ]; then
    lxc file push "$E2E_TEXT_COMP" "$VM/root/myna-text+model-disfluency-en.comp"
    comp=/root/myna-text+model-disfluency-en.comp
fi
assert_on "precondition: Parakeet is connected" "snap connections myna | grep -q 'myna:backend.*myna-parakeet:provider'"
assert_on "precondition: no text provider is installed" '! snap list myna-text'
assert_on "the tree's myna-text is installed" "sudo snap install --dangerous /root/myna-text.snap $comp"
assert_on "myna-text is connected" "sudo snap connect myna:backend myna-text:provider"
assert_on "Parakeet stays connected" "snap connections myna | grep -q 'myna:backend.*myna-parakeet:provider'"
assert_on "the dictation language is English" "snap run myna.config set language en"
assert_on "precondition: no setup was saved yet (an install runs As spoken)" \
    "! grep -q '^graphs=' $STORE && ! grep -q '^active-dictation-graph=' $STORE"
# The ready-made Clean and tidy, as picking it in Settings saves it.
assert_on "Clean and tidy is the active setup and the history is kept" \
    "$EDIT add '$CLEAN' set active-dictation-graph \"'clean-and-tidy'\" set processing-history true"
assert_on "the daemon is restarted on the new connection" \
    "systemctl --user restart snap.myna.myna.service && $LIB && wait_until 60 dictation_state_is idle"
assert_soon "the daemon lists Clean and tidy's three steps" \
    "$MODELS | grep -q text.cleanup && $MODELS | grep -q text.numbers && $MODELS | grep -q text.punctuation"
assert_dict "the virtual microphone is made the default source" 'mic_make_default'
dict 'mic_start myna-shot/speech.wav'
assert_dict "the virtual keyboard is up" 'keys_start'
dict 'key escape'
assert_dict "the field app is up" 'field_start'
assert_dict "the field is focused and the window active" 'field_clear && field_focus other && field_focus plain'
# The HUD as the desktop hosts it: GNOME's shell extension is in the deb, which
# the VM has not got, so the host the deb autostarts on Xfce and Plasma runs
# it. On GNOME without the extension layer-shell is refused and the HUD exits:
# no HUD is no failure of the soak, it watches what is there.
HUD=''
# shellcheck disable=SC2016 # expands in the VM
if dict 'hud_host_start && sleep 3 && pgrep -u "$USER" -x myna-hud' >/dev/null 2>&1; then HUD=,myna-hud,myna-hud-host; echo "PASS: the HUD and its host are up"; else echo "NOTE: no HUD in this session; not watched"; fi
REQUIRE="myna-desktop,server,myna-text,pipewire,wireplumber,ibus-daemon$HUD"
dict 'ps -eo pid,user,comm,args > myna-shot/out/ps-start.txt'

step 0b "a short dictation proves the setup, then the record is switched off"
dict dictation_toggle
assert_dict "recording" 'wait_until 30 dictation_state_is recording'
assert_dict "the daemon hears the speech" 'wait_until 20 dictation_hears_audio'
sleep 15
dict dictation_toggle
assert_dict "idle after the stop" 'wait_until 90 dictation_state_is idle'
LAST="tail -n1 $HISTORY"
assert_on "the history records the dictation" "$LAST | jq -e '.typed | length > 0'"
assert_on "Clean and tidy was the setup that ran" "$LAST | jq -e '.chain[0] == \"clean-and-tidy\"'"
assert_on "Parakeet heard it" "$LAST | jq -e '.model | test(\"parakeet\")'"
assert_on "all three steps ran" "$LAST | jq -e '[.steps[].task] | (index(\"text.cleanup\") != null and index(\"text.numbers\") != null and index(\"text.punctuation\") != null)'"
evidence short
# The record keeps the whole press's audio in the daemon (16-bit, 1.8 MiB a
# minute, by design): a person who dictates for long has it off, as shipped.
# E2E_SOAK_HISTORY=1 keeps it on, to measure that tape.
[ -n "${E2E_SOAK_HISTORY:-}" ] || assert_on "the record is off for the soak, as shipped" "$EDIT set processing-history false"
assert_dict "the field is cleared and focused afresh" 'field_clear && field_focus other && field_focus plain'

step 1 "the dictation: ${MINUTES} minutes, sampled every 10 s"
dict 'rm -f myna-shot/out/soak.done myna-shot/out/soak.stop'
on "sudo setsid python3 -I myna-shot/soak-sample.py $OUT $(on 'id -u' | tr -d '\r') $SECONDS_TOTAL --words '$CLIP_WORDS' --require $REQUIRE >$OUT/soak-sample.log 2>&1 </dev/null &"
assert_dict "the sampler wrote its first rows" "wait_until 60 test -s $OUT/soak-state.csv"
dict dictation_toggle
assert_dict "recording" 'wait_until 30 dictation_state_is recording'
assert_dict "the daemon hears the speech" 'wait_until 20 dictation_hears_audio'
deadline=$((SECONDS + SECONDS_TOTAL + 300))
until on "test -f $OUT/soak.done" >/dev/null 2>&1; do
    if [ $SECONDS -ge $deadline ]; then echo "FAIL: the sampler never finished"; FAILED=1; break; fi
    sleep 20
done
WHY=$(on "cat $OUT/soak.done 2>/dev/null" | tr -d '\r')
echo "the sampler ended: ${WHY:-never}"

step 2 "the end of the dictation, and the tail"
if on "$LIB; dictation_state_is recording" >/dev/null 2>&1; then
    dict dictation_toggle
else
    echo "NOTE: the daemon was not recording at the end"
fi
assert_dict "idle after the stop" 'wait_until 120 dictation_state_is idle'
# The last segment is typed before the daemon says idle; this only lets the
# field app's own report catch up.
sleep 3
FINAL=$(on "jq -r .plain $OUT/field.json | grep -oiE '$CLIP_WORDS' | wc -l" | tr -d '\r')
echo "clip words typed in all: ${FINAL:-?}"
evidence soak

step 3 "the report"
REPORT="python3 -I myna-shot/soak-report.py $OUT/soak.csv $OUT/soak-state.csv --svg $OUT/soak.svg --done ${WHY:-never}"
[ -z "$FINAL" ] || REPORT="$REPORT --final-matches $FINAL"
if on "$REPORT > $OUT/soak-report.txt 2>&1; rc=\$?; cat $OUT/soak-report.txt; exit \$rc"; then :; else FAILED=1; fi
assert_on "the chart was written" "test -s $OUT/soak.svg"
assert_on "the CSV has a row per process and sample" "[ \$(wc -l < $OUT/soak.csv) -gt $((SECONDS_TOTAL / 10)) ]"

step 4 "the daemon"
assert_dict "the daemon lost no audio and reports no error" \
    '[ -z "$(dictation_prop LastError)" ] && dictation_state_is idle'
[ -z "$HUD" ] || assert_dict "the HUD's log has no GTK critical" 'hud_log_clean'

suite_status
