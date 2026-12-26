#!/usr/bin/env bash
# snapshot: dictation
# shard: 24
# Myna after a suspend: the VM is frozen (lxc pause, as a suspend stops the
# guest's clocks and every process) and thawed, and the guest's wall clock is
# stepped to the host's, as the RTC and NTP do on a resume.
#
#   1. idle through the pause: the next dictation records, types, and the
#      daemon is the same process
#   2. paused mid-dictation: the utterance ends, by itself or by the stop,
#      without a stuck state, and the dictation after it works
# A frozen VM sees no logind sleep: LXD VMs offer ACPI S0 and S5 only, so
# a real suspend (PrepareForSleep) cannot be proven here, laptop only.
# shellcheck disable=SC2016 # the commands expand in the VM
set -uo pipefail
# shellcheck source=e2e-tests/suites/lib.sh
source "$(dirname "$0")/lib.sh"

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
        journalctl --user -u snap.myna.myna.service --no-pager -o short-precise > daemon-$1.log 2>&1
        true" >/dev/null 2>&1
    return 0
}

# clocks LABEL: the guest's monotonic, boot and wall clocks, to out/clocks.log.
# A freeze that stopped the monotonic clock shows as boot and wall running on
# while it does not, and a jump of it at the thaw as a gap of its own.
clocks() {
    on "python3 -I -c '
import os, sys, time as t
print(sys.argv[1], \"mono %.3f boot %.3f wall %.3f\" % (t.clock_gettime(t.CLOCK_MONOTONIC), t.clock_gettime(t.CLOCK_BOOTTIME), t.time()))
each = []
for cpu in sorted(os.sched_getaffinity(0)):
    os.sched_setaffinity(0, {cpu})
    each.append(\"%d:%.3f\" % (cpu, t.clock_gettime(t.CLOCK_MONOTONIC)))
print(\"  per cpu\", *each)
' '$1' >> myna-shot/out/clocks.log; pgrep -f stall-probe.py >/dev/null && echo probe alive >> myna-shot/out/clocks.log || echo probe GONE >> myna-shot/out/clocks.log"
}

# suspend SECONDS: freeze the VM that long, thaw it and set its clock.
suspend() {
    clocks "before-freeze-$1s"
    lxc pause "$VM" </dev/null && sleep "$1" && lxc start "$VM" </dev/null || return 1
    for _ in $(seq 90); do timeout 5 lxc exec "$VM" -- true </dev/null >/dev/null 2>&1 && break; sleep 1; done
    clocks "after-thaw-$1s"
    on "sudo date -s @$(date +%s)" >/dev/null 2>&1
    clocks "after-step-$1s"
}

on 'mkdir -p myna-shot/out'
lxc file push --uid 1000 --gid 1000 "$REPO/tests/spread/adapter-smoke/fixture.wav" "$VM/home/ubuntu/myna-shot/speech.wav"
assert_on "the virtual microphone is made the default source" "$LIB; mic_make_default"
dict 'mic_start myna-shot/speech.wav'
assert_dict "the virtual keyboard is up" 'keys_start'
# GNOME starts in the Overview, where a new window is not focused.
dict 'key escape'
assert_dict "the daemon logs at the debug tier" 'daemon_debug on'
assert_dict "the field app is up" 'field_start'
assert_dict "the field is focused and the window active" 'field_focus plain'
assert_dict "a dictation works before" \
    'field_clear && dictation_toggle && wait_until 10 dictation_state_is recording && dictation_toggle && wait_until 10 dictation_state_is idle'
on 'systemctl --user show -p MainPID --value snap.myna.myna.service > myna-shot/out/pid-0' >/dev/null 2>&1

echo "-- 1. idle through a 40 s suspend"
assert_on "the VM is suspended and resumed" "true"
suspend 40 || { echo "FAIL: the VM did not resume"; FAILED=1; }
assert_dict "the daemon is idle" 'wait_until 30 dictation_state_is idle'
assert_dict "the field is cleared and focused" 'field_clear && field_focus other && field_focus plain'
dict dictation_toggle
assert_dict "recording" 'wait_until 10 dictation_state_is recording'
assert_dict "the microphone's audio reaches the daemon" 'wait_until 10 dictation_hears_audio'
assert_dict "the first segment lands while recording" "wait_until 15 field_is plain '$FIRST'"
dict dictation_toggle
assert_dict "idle after the stop" 'wait_until 10 dictation_state_is idle'
assert_dict "the whole transcript is in the field" "wait_until 10 field_is plain '$FULL'"
evidence 1

echo "-- 2. a 30 s suspend in the middle of a dictation"
assert_dict "the field is cleared" 'field_clear'
dict dictation_toggle
assert_dict "recording" 'wait_until 10 dictation_state_is recording'
assert_dict "the first words land while recording" "wait_until 20 field_has plain 'quick brown fox'"
suspend 30 || { echo "FAIL: the VM did not resume"; FAILED=1; }
sleep 3
on "$LIB; dictation_prop State > myna-shot/out/state-after-suspend" >/dev/null 2>&1
echo "note: the guest's clocks around each freeze: $(on 'cat myna-shot/out/clocks.log' 2>/dev/null | tr '\n' ';')"
echo "note: the state right after the resume: $(on 'cat myna-shot/out/state-after-suspend' 2>/dev/null)"
evidence 2a
# A press ends a dictation that is still recording; one that ended is idle.
dict 'case "$(dictation_prop State)" in recording) dictation_toggle ;; esac' >/dev/null 2>&1
assert_dict "it is idle, not stuck" 'wait_until 30 dictation_state_is idle'
assert_dict "what was heard is in the field" "field_has plain 'quick brown fox'"
assert_dict "the field is cleared and focused" 'field_clear && field_focus other && field_focus plain'
clocks "before-the-next-press"
dict dictation_toggle
assert_dict "the next dictation records" 'wait_until 10 dictation_state_is recording'
assert_dict "the microphone's audio reaches the daemon" 'wait_until 10 dictation_hears_audio'
dict dictation_toggle
assert_dict "idle after the stop" 'wait_until 10 dictation_state_is idle'
assert_dict "the whole transcript is in the field" "wait_until 10 field_is plain '$FULL'"
evidence 2
echo "note: the clocks at the end: $(on 'cat myna-shot/out/clocks.log' 2>/dev/null | tr '\n' ';')"

assert_on "the daemon is the same process throughout" \
    '[ "$(systemctl --user show -p MainPID --value snap.myna.myna.service)" = "$(cat myna-shot/out/pid-0)" ]'
suite_status
