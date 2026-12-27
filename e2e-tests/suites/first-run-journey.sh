#!/usr/bin/env bash
# snapshot: bare
# shard: 27
# opt-in
# requires: E2E_JOURNEY
# The first-run journey of a person on a bare machine, each step timed, with
# the bytes it fetched and the prompts it raised: first Settings launch (the
# onboarding Welcome), Install all components (snapd flag, Myna, the model),
# Done into Settings, and the first dictation, spoken into a text field and
# typed by the real Parakeet.
# Budgets (the task harden-first-run-journey): no prompt beyond snapd's own,
# and the first dictation typed within 60 s of the model being ready (the
# install's last task done), the clip's own length included.
# The table is printed as `JOURNEY` lines in the job's log. The
# rig (microphone, keyboard, text field) is up before onboarding, so none of
# its time is in a step. Opt-in: E2E_JOURNEY=1, set by the nightly and by a
# dispatch naming this suite.
set -uo pipefail
# shellcheck source=e2e-tests/suites/lib.sh
source "$(dirname "$0")/lib.sh"

LIB='. myna-shot/dictation-lib.sh'
P=onboarding-$REL
S=shots/first-run-journey
SENTENCE='the quick brown fox jumps over the lazy dog'

dict() { on "$LIB; $1"; }
assert_dict() { # description command
    if dict "$2" >/dev/null 2>&1; then echo "PASS: $1"; else echo "FAIL: $1"; FAILED=1; fi
}
# stampat LABEL OUTPUT: the epoch of a `stamp:LABEL` the driver printed.
stampat() { sed -n "s/.*shot-driver: stamp $1 \([0-9.]*\).*/\1/p" <<< "$2" | tail -n1; }
# secs FROM TO: the difference, one decimal.
secs() { python3 -c "print(f'{$2 - $1:.1f}')"; }

echo "-- 0. the rig, before onboarding: microphone, keyboard, text field"
assert_on "precondition: no Myna on the machine" '! snap list myna >/dev/null 2>&1'
install_hud_host_entry
# The bare snapshot has no virtual microphone (provision.sh makes it in a later
# stage): the same PipeWire config, then a restart of the user's audio.
CONF=$(mktemp)
sed -n '/^context.objects/,/^]$/p;/^context.modules/,/^]$/p' "$(dirname "$0")/../vm/provision.sh" > "$CONF"
[ -s "$CONF" ] || { echo "FAIL: provision.sh has no microphone config"; FAILED=1; }
lxc file push --uid 0 --gid 0 "$CONF" "$VM/etc/pipewire/pipewire.conf.d/50-myna-e2e-mic.conf" --create-dirs --mode 0644
rm -f "$CONF"
# shellcheck disable=SC2016 # expands in the VM
if out=$(on 'sudo chmod 755 /etc/pipewire /etc/pipewire/pipewire.conf.d
     sudo chmod 644 /etc/pipewire/pipewire.conf.d/50-myna-e2e-mic.conf
     systemctl --user restart pipewire.socket pipewire pipewire-pulse wireplumber
     for _ in $(seq 40); do pw-dump | grep -q myna-e2e-mic && exit 0; sleep 1; done
     ls -l /etc/pipewire/pipewire.conf.d; cat /etc/pipewire/pipewire.conf.d/50-myna-e2e-mic.conf | head -5
     systemctl --user status pipewire wireplumber --no-pager | head -20
     journalctl --user -u pipewire -n 20 --no-pager; exit 1' 2>&1); then
    echo "PASS: audio restarts with the virtual microphone"
else
    echo "$out"; echo "FAIL: audio restarts with the virtual microphone"; FAILED=1
fi
assert_dict "the virtual microphone is made the default source" 'mic_make_default'
assert_dict "the virtual keyboard is up" 'keys_start'
# The field app is GTK4 (python3-gi): the rig stage of provisioning installs its
# typelib, which a bare Xubuntu noble lacks.
assert_on "the field app's GTK4 typelib is installed" \
    "dpkg -s gir1.2-gtk-4.0 >/dev/null 2>&1 || { $(apt_refresh_install gir1.2-gtk-4.0); }"
assert_dict "the field app is up" 'field_start'
assert_dict "the clip is playable" 'test -s myna-shot/en-sentence.wav'
SNAPS_BEFORE=$(on 'sudo du -sb /var/lib/snapd/snaps | cut -f1' | tr -d '\r')
on 'sudo journalctl --rotate >/dev/null 2>&1; true' >/dev/null 2>&1

echo "-- 1. first Settings launch, install, Done"
T_LAUNCH=$(on 'date +%s.%N' | tr -d '\r')
OUT=$(shot --polkit allow --monitor "$P" \
    "waitfor:Next@$BTN" stamp:welcome shot:$S/01-welcome.png \
    "click:Next@$BTN" "waitfor:Install all components" stamp:components shot:$S/02-components.png \
    "click:Install all components" stamp:install-clicked "gone:Install all components" \
    "burst:$P-install:5:900:How to dictate=failed" stamp:install-done \
    "waitfor:Done@$BTN" shot:$S/04-how-to-dictate.png \
    "click:Done@$BTN" "waitfor:Diagnostics" stamp:settings shot:$S/05-settings.png 2>&1)
rc=$?
grep -v "wrote\|burst" <<< "$OUT" | tail -n 30
[ "$rc" = 0 ] || { echo "FAIL: the onboarding run failed"; FAILED=1; suite_status; exit 1; }
T_welcome=$(stampat welcome "$OUT")
T_components=$(stampat components "$OUT")
T_install_clicked=$(stampat install-clicked "$OUT")
T_install_done=$(stampat install-done "$OUT")
T_settings=$(stampat settings "$OUT")

echo "-- 2. what the install fetched and the prompts it raised"
SNAPS_AFTER=$(on 'sudo du -sb /var/lib/snapd/snaps | cut -f1' | tr -d '\r')
BYTES=$((SNAPS_AFTER - SNAPS_BEFORE))
# shellcheck disable=SC2016 # expands in the VM
SNAPS=$(on 'cd /var/lib/snapd/snaps && ls -l myna*.snap 2>/dev/null | awk "{print \$5, \$9}"' | tr -d '\r')
echo "$SNAPS"
PROMPTS=$(on "sudo journalctl -u polkit --no-pager -o cat 2>/dev/null | sed -n 's/.*myna-shot asked //p' | sort | uniq -c" | tr -d '\r')
echo "polkit actions asked:"; echo "$PROMPTS"
OWN=$(grep -v "io.snapcraft.snapd" <<< "$PROMPTS" | grep -c . || true)
if [ "$OWN" = 0 ]; then echo "PASS: no prompt beyond snapd's"; else echo "FAIL: $OWN prompt(s) beyond snapd's"; FAILED=1; fi

echo "-- 3. the first dictation, as soon as the model is ready"
assert_dict "the daemon is idle" 'wait_until 90 dictation_state_is idle'
T_IDLE=$(on 'date +%s.%N' | tr -d '\r')
# Settings, where the onboarding ended, is the active window; a person goes on to the app they dictate into.
on 'pkill -x myna-config; true' >/dev/null 2>&1
assert_dict "the plain field is focused" 'field_focus plain'
# shellcheck disable=SC2016 # expands in the VM
dict 'field_is active true || { echo "FIELDDIAG state: $(cat $FIELD_STATE)"; tail -n 20 $HOME/myna-shot/out/field-app.log | sed "s/^/FIELDDIAG log: /"; echo "FIELDDIAG procs: $(pgrep -a -u $USER -f field-app | tr "\n" ";")"; }' 2>&1 | sed 's/^/DIAG /'
# Xfce and KDE draw the pill with the HUD host; GNOME's shell extension is not
# in the VM. Start the host so the cold press has a pill to screenshot.
case $DESKTOP in
    gnome) HUD=0 ;;
    *)
        HUD=1
        dict journal_mark
        assert_dict "the HUD host runs the HUD" 'hud_host_start'
        assert_dict "the HUD is registered with the daemon" 'wait_until 30 hud_registered'
        ;;
esac
# The press and the clip run in one VM script, so the timings are the VM's and
# not the SSH round trips'. The press must answer at once: capture opens and
# the indicator shows loading (the model may still be cold) while the audio
# waits in the capture buffer. While the clip plays through the load the level
# meter moves.
# shellcheck disable=SC2016 # expands in the VM
COLD=$(dict '
    T0=$(date +%s.%N)
    dictation_toggle
    n=0
    while dictation_state_is idle && [ $n -lt 250 ]; do sleep 0.02; n=$((n + 1)); done
    T1=$(date +%s.%N)
    echo "PRESS_AT $T0"
    echo "RESPONDED_AT $T1"
    echo "PRESS_STATE $(dictation_prop State)"
    timeout 120 pw-cat --playback --target $MIC_SINK myna-shot/en-sentence.wav & clip=$!
    shot=0
    while kill -0 $clip 2>/dev/null; do
        if [ '"$HUD"' = 1 ] && [ $shot = 0 ]; then
            (sleep 1.5; CHECKPOINT_SUITE=first-run-journey checkpoint 01-cold-load) & shotpid=$!; shot=1
        fi
        echo "PILL $(dictation_prop State) $(dictation_prop AudioRms) $(dictation_prop StatusMessage)"
        sleep 0.25
    done
    wait $clip; [ -z "${shotpid:-}" ] || wait $shotpid; echo "CLIP_DONE"' 2>&1 | tr -d '\r')
printf "%s\n" "$COLD" | awk '{print "COLD " $0}'
T_PRESS=$(echo "$COLD" | awk '/^PRESS_AT/ {print $2}')
T_REC=$(echo "$COLD" | awk '/^RESPONDED_AT/ {print $2}')
PRESS_S=$(secs "$T_PRESS" "$T_REC")
if python3 -c "import sys; sys.exit(0 if $PRESS_S < 0.5 else 1)"; then echo "PASS: the press answered in $PRESS_S s (budget 0.5)"; else echo "FAIL: the press took $PRESS_S s (budget 0.5)"; FAILED=1; fi
PILLS=$(echo "$COLD" | grep -c '^PILL ' || true)
WAIT_LABELS=$(echo "$COLD" | grep '^PILL ' | grep -vc ' Listening$' || true)
PEAK=$(echo "$COLD" | awk '/^PILL / && $3 > m {m = $3} END {print m + 0}')
# Onboarding installs Myna from the store channel, so the label is the
# channel's: it must say Listening from the press, the load included.
if [ "$PILLS" -gt 0 ] && [ "$WAIT_LABELS" = 0 ]; then echo "PASS: the pill said Listening in all $PILLS samples"; else echo "FAIL: the pill did not say Listening in $WAIT_LABELS of $PILLS samples"; FAILED=1; fi
if python3 -c "import sys; sys.exit(0 if $PEAK > 0.01 else 1)"; then echo "PASS: the level meter moved (peak $PEAK)"; else echo "FAIL: the level meter never moved (peak $PEAK)"; FAILED=1; fi
# Everything the user session logged from just before the press: where the
# first press's seconds went.
echo "== the user journal around the first press (press at $T_PRESS)"
on "journalctl --user --since @$(python3 -c "print($T_PRESS - 3)") --until @$(python3 -c "print($T_REC + 1)") -o short-precise --no-pager | cut -c1-230 | tail -n 160" | sed 's/^/FIRSTPRESS /'
dict dictation_toggle
assert_dict "idle after the stop" 'wait_until 180 dictation_state_is idle'
# shellcheck disable=SC2016 # expands in the VM
assert_dict "words reached the field" 'typed() { [ -n "$(field_get plain)" ]; }; wait_until 30 typed'
T_TYPED=$(on 'date +%s.%N' | tr -d '\r')
dict "echo \"typed: \$(field_get plain)\""
assert_dict "the field is close to the sentence said" \
    "field_get plain | python3 -I myna-shot/typed-score.py myna-parakeet en '$SENTENCE'"

echo "-- 4. the table"
{
    echo "| step ($DESKTOP $REL) | seconds |"
    echo "|---|---|"
    echo "| first Settings launch to the Welcome page | $(secs "$T_LAUNCH" "$T_welcome") |"
    echo "| Welcome to the install offer | $(secs "$T_welcome" "$T_components") |"
    echo "| Install all components, to How to dictate | $(secs "$T_install_clicked" "$T_install_done") |"
    echo "| Done to Settings open | $(secs "$T_install_done" "$T_settings") |"
    echo "| Settings open to the daemon idle | $(secs "$T_settings" "$T_IDLE") |"
    echo "| press to loading or recording (budget 0.5) | $(secs "$T_IDLE" "$T_REC") |"
    echo "| recording to words in the field (the clip included) | $(secs "$T_REC" "$T_TYPED") |"
    echo "| model ready to the first words typed (budget 60) | $(secs "$T_install_done" "$T_TYPED") |"
    echo "| bytes the install added to /var/lib/snapd/snaps | $BYTES |"
    echo "| prompts beyond snapd's (budget 0) | $OWN |"
} | sed 's/^/JOURNEY /'
LATE=$(python3 -c "print(1 if $T_TYPED - $T_install_done > 60 else 0)")
if [ "$LATE" = 0 ]; then echo "PASS: the first dictation was typed within 60 s of the model being ready"; else echo "FAIL: the first dictation took more than 60 s after the model was ready"; FAILED=1; fi
suite_status
