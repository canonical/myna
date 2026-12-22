#!/usr/bin/env bash
# snapshot: dictation
# shard: 10
# requires: E2E_MYNA_DEB
# The daemon's packaging identity and its launchers, on the installed snap in
# a real session (E2E_MYNA_SNAP: the tree's, or the released snap with
# E2E_PACKAGING=released, which has no Packaging property):
#
#   1. the daemon publishes kind snap, portal id snap.myna and the
#      `snap run myna.hud` / `myna.captions` launchers; a released daemon
#      publishes no property at all
#   2. `myna.toggle` (the myna CLI over D-Bus, the `desktop` plug) starts
#      and stops a dictation
#   3. the HUD, started by the desktop (GNOME: the deb's shell extension
#      after a login; Xubuntu, Plasma: myna-hud-host), is the snap's own
#      confined app and exits when the daemon drops its name, so no
#      process blocks `snap refresh`
#   4. with the daemon down, `myna.toggle` fails and says so
#   5. the HUD returns with the daemon
#   6. `myna.install-shortcut` binds the snap's launcher on GNOME and says
#      what to do instead where it cannot
# shellcheck disable=SC2016 # the commands expand in the VM
set -uo pipefail
# shellcheck source=e2e-tests/suites/lib.sh
source "$(dirname "$0")/lib.sh"

REPO=$(git -C "$(dirname "$0")" rev-parse --show-toplevel)
LIB='. myna-shot/dictation-lib.sh'
RELEASED=${E2E_PACKAGING:-tree}
PROP='busctl --user --json=short get-property com.canonical.Myna.Dictation /com/canonical/Myna/Dictation com.canonical.Myna.Dictation Packaging'

dict() { on "$LIB; $1"; }
assert_dict() { # description command
    if dict "$2" >/dev/null 2>&1; then echo "PASS: $1"; else echo "FAIL: $1"; FAILED=1; fi
}

on 'mkdir -p myna-shot/out'
lxc file push --uid 1000 --gid 1000 "$REPO/tests/spread/adapter-smoke/fixture.wav" "$VM/home/ubuntu/myna-shot/speech.wav"
assert_on "precondition: the daemon is idle" "$LIB; wait_until 20 dictation_state_is idle"
assert_on "the virtual microphone is made the default source" "$LIB; mic_make_default"
dict 'mic_start myna-shot/speech.wav'
assert_dict "the virtual keyboard is up" 'keys_start'
dict 'key escape'
assert_dict "the field app is up" 'field_start'
assert_dict "the field is focused and the window active" 'field_focus plain'

echo "-- 1. what the daemon says about its packaging"
if [ "$RELEASED" = released ]; then
    assert_on "the released daemon has no Packaging property" "! $PROP"
else
    assert_on "the daemon is a snap" "$PROP | jq -e '.data | fromjson | .kind == \"snap\"'"
    assert_on "its portal identity is snap.myna" "$PROP | jq -e '.data | fromjson | .portal_app_id == \"snap.myna\"'"
    assert_on "the HUD runs through snap run" \
        "$PROP | jq -e '.data | fromjson | .hud == [\"snap\",\"run\",\"myna.hud\"]'"
    assert_on "so do the captions" \
        "$PROP | jq -e '.data | fromjson | .captions == [\"snap\",\"run\",\"myna.captions\"]'"
fi

echo "-- 2. myna.toggle starts and stops a dictation"
assert_on "myna.toggle reaches the daemon" 'myna.toggle'
assert_dict "recording" 'dictation_await_recording 30'
assert_on "myna.toggle again" 'myna.toggle'
assert_dict "idle after the stop" 'wait_until 10 dictation_state_is idle'

echo "-- 3. the desktop starts the snap's HUD, which leaves with the daemon"
if [ "$DESKTOP" = gnome ]; then
    # GNOME's shell extension hosts the HUD; it is scanned at a login.
    lxc file push "$E2E_MYNA_DEB" "$VM/root/myna-config.deb"
    PROXY=$(apt_proxy)
    assert_on "the myna-config deb installs with its dependencies" \
        "sudo DEBIAN_FRONTEND=noninteractive apt-get install -y -q ${PROXY:+-o Acquire::http::Proxy=$PROXY} /root/myna-config.deb"
    on "gsettings set org.gnome.shell enabled-extensions \"['myna-shell@canonical.com']\"" >/dev/null 2>&1
    gnome_relogin
    if [ "$(extension_state)" = 1 ]; then echo "PASS: the extension is active"; else echo "FAIL: the extension is active"; FAILED=1; fi
    assert_dict "the extension starts the HUD" 'wait_until 60 pgrep -u "$USER" -x myna-hud'
else
    dict journal_mark
    assert_dict "the HUD host runs the HUD" 'hud_host_start'
fi
assert_dict "the HUD is the snap's own app, confined" \
    'grep -q "^snap.myna.hud " /proc/$(pgrep -u "$USER" -x myna-hud | head -n1)/attr/current'
assert_on "the daemon stops" 'systemctl --user stop snap.myna.myna.service'
assert_dict "the idle HUD exits when the daemon drops its name" \
    'wait_until 30 bash -c "! pgrep -u $USER -x myna-hud"'
[ "$DESKTOP" = gnome ] || assert_dict "the host stays up" 'pgrep -u "$USER" -x myna-hud-host'

echo "-- 4. a toggle with no daemon says so"
assert_on "myna.toggle fails" '! myna.toggle'
[ "$RELEASED" = released ] || assert_on "and names the daemon" 'myna.toggle 2>&1 | grep -q "cannot reach the myna daemon"'

echo "-- 5. the HUD comes back with the daemon"
assert_on "the daemon starts" 'systemctl --user start snap.myna.myna.service'
assert_dict "the HUD is back, confined" \
    'wait_until 60 pgrep -u "$USER" -x myna-hud && grep -q "^snap.myna.hud " /proc/$(pgrep -u "$USER" -x myna-hud | head -n1)/attr/current'

echo "-- 6. myna.install-shortcut"
KEYS=/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/myna/
if [ "$DESKTOP" = gnome ]; then
    # A sideloaded snap has no auto-connection; the store's declaration connects this one.
    assert_on "the gsettings plug is connected" "sudo snap connect myna:gsettings"
    # dconf-service exits when idle; the command must start it itself.
    on 'pkill -u "$USER" -x dconf-service; true'
    assert_dict "it binds <Super>t" "session_env; snap run myna.install-shortcut '<Super>t'"
    assert_on "the binding is Super+T" "dconf read ${KEYS}binding | grep -q '<Super>t'"
    assert_on "it runs the daemon's Toggle" "dconf read ${KEYS}command | grep -q 'Dictation.Toggle'"
else
    assert_dict "it refuses" "session_env; ! snap run myna.install-shortcut '<Super>t'"
    [ "$RELEASED" = released ] || assert_dict "and points at Myna Settings" \
        "session_env; snap run myna.install-shortcut '<Super>t' 2>&1 | grep -q 'Myna Settings'"
fi
dict 'mic_stop' >/dev/null 2>&1
suite_status
