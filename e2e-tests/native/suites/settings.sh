#!/usr/bin/env bash
# requires: E2E_NATIVE_CONFIG
# Myna Settings on the installed, snapd-free machine: the native runtime. The
# daemon is the installed unit, the providers are the installed sockets and
# the settings of a backend are a file in ~/.config/myna/backends. The tree's
# myna-config (E2E_NATIVE_CONFIG, built as the snap lanes' binary is) is
# pushed over the installed one and finds out how Myna is installed from the
# daemon, with no flag.
#
#   1. no snapd, a native daemon, and a stand-in listening where snapd's
#      socket would be, so that any call to it is counted
#      (1b) with no daemon on the bus Settings is native all the same
#   2. Diagnostics renders: the report names the machine and the daemon and
#      says nothing of snaps
#   3. the model menu offers "Change the Shared Model" and a switch writes
#      the speech-model setting, which the daemon then follows; Plugins has no
#      Install, Remove or Connect
#   4. Model Settings shows the server's defaults beside the backend's file,
#      and an edit of a key the file did not hold lands in it
#   5. Settings never reached for snapd, pkexec or modelctl, and never
#      trapped on a GLib critical (it runs under gdb with criticals fatal;
#      a trap leaves out/critical-backtrace-*.txt among the artifacts)
# shellcheck disable=SC2016 # the assertions expand in the VM
set -uo pipefail
# shellcheck source=e2e-tests/suites/lib.sh
source "$(dirname "$0")/../../suites/lib.sh"

REPO=$(git -C "$(dirname "$0")" rev-parse --show-toplevel)
S=shots/native-settings
BACKENDS='$HOME/.config/myna/backends'
# SETTINGS_FAMILY and SETTINGS_LABEL name the real speech provider (debs-settings.sh
# sets them to the packaged one); the tree-binary lane keeps Whisper.
FAMILY=${SETTINGS_FAMILY:-whisper}
LABEL=${SETTINGS_LABEL:-Whisper}
FILE="$BACKENDS/myna-$FAMILY.toml"
REPORT=native-settings-report.txt
ROW="Unload when idle (seconds)"
step() { echo "-- $1. $2"; }
# The Settings window, with the daemon's restart unit named as a package's
# maintainer scripts would.
nshot() {
    on "MYNA_CATCH_CRITICAL=1 MYNA_RESTART_UNIT=myna-desktop.service myna-shot/shot.sh --display $SHOT_DISPLAY $(printf '%q ' "$@")"
}
BUS='busctl --user get-property com.canonical.Myna.Dictation /com/canonical/Myna/Dictation com.canonical.Myna.Dictation'

step 1 "no snapd, a native daemon, a counted stand-in for snapd's socket"
on 'mkdir -p myna-shot/out' >/dev/null 2>&1
assert_on "precondition: no snapd on the machine" '! command -v snap && [ ! -e /var/lib/snapd ]'
assert_soon "the daemon runs as the installed unit" 'systemctl --user is-active myna-desktop.service'
assert_soon "the daemon says it is a native install" "$BUS Packaging | grep -q native"
if [ -n "${E2E_NATIVE_CONFIG:-}" ]; then
    lxc file push --uid 1000 --gid 1000 --mode 0755 "$E2E_NATIVE_CONFIG" "$VM/home/ubuntu/myna-shot/myna-config"
else
    on 'cp /usr/bin/myna-config myna-shot/myna-config'
fi

step 1b "no daemon on the bus: Settings still reads the machine as native"
# Before the stand-in below: a socket where snapd's would be is snapd.
on 'systemctl --user stop myna-desktop.service'
assert_on "the daemon is down" '! systemctl --user is-active --quiet myna-desktop.service'
nshot waitfor:"Add Setup" tab:Diagnostics "waittext:Diagnostic report=Machine" \
    shot:$S/00-no-daemon.png "savetext:Diagnostic report=native-down-report.txt" \
    || { echo "FAIL: Settings with no daemon"; FAILED=1; }
assert_on "the report names the machine and says nothing of snaps" \
    "grep -q '^Machine:' myna-shot/out/native-down-report.txt && ! grep -qi snap myna-shot/out/native-down-report.txt"
assert_on "Settings did not look for snapd" '! grep -qiE "snapd|modelctl" myna-shot/out/app.log'
on 'systemctl --user start myna-desktop.service'
assert_soon "the daemon is back" "$BUS Packaging | grep -q native"
TRAP=$(mktemp)
cat > "$TRAP" <<'EOF'
import os, socket, sys
path, log = sys.argv[1], sys.argv[2]
if os.path.exists(path):
    os.unlink(path)
server = socket.socket(socket.AF_UNIX)
server.bind(path)
os.chmod(path, 0o666)
server.listen(8)
while True:
    conn, _ = server.accept()
    with open(log, "a") as out:
        out.write("connection\n")
    conn.close()
EOF
lxc file push --uid 1000 --gid 1000 "$TRAP" "$VM/home/ubuntu/myna-shot/snapd-trap.py"
rm -f "$TRAP"
on ': > myna-shot/out/snapd-trap.log; sudo setsid -f python3 myna-shot/snapd-trap.py /run/snapd.socket /home/ubuntu/myna-shot/out/snapd-trap.log </dev/null >/dev/null 2>&1'
assert_soon "something listens where snapd's socket would be" 'test -S /run/snapd.socket'
# A backend file with two of the keys Settings shows, as a person or a
# package leaves it.
on "mkdir -p $BACKENDS && printf '# mine\nstreaming = true\n' > $FILE"
# A second speech provider, so there is a model to switch to.
assert_on "a second provider listens" "systemctl --user start myna-server@fake.socket myna-server@$FAMILY.socket"
assert_on "an on-demand scan publishes what the providers say" \
    'busctl --user call com.canonical.Myna.Dictation /com/canonical/Myna/Dictation com.canonical.Myna.Dictation ScanModelEngines'

step 2 "Diagnostics renders, with nothing of snaps in it"
nshot waitfor:"Add Setup" tab:Diagnostics "waittext:Diagnostic report=Machine" \
    shot:$S/01-diagnostics.png "savetext:Diagnostic report=$REPORT" \
    || { echo "FAIL: the Diagnostics tab"; FAILED=1; }
assert_on "the report names Settings and the machine" \
    "grep -q '^Myna Settings ' myna-shot/out/$REPORT && grep -q '^Machine:' myna-shot/out/$REPORT"
assert_on "the report says nothing of snaps or snapd" "! grep -qi snap myna-shot/out/$REPORT"

step 3 "the model menu offers a switch, and the daemon follows it"
STORE='$HOME/.config/glib-2.0/settings/keyfile'
lxc file push --uid 1000 --gid 1000 "$REPO/tests/spread/adapter-smoke/fixture.wav" "$VM/home/ubuntu/myna-shot/speech.wav"
CHIP="click:speech model, choose another or open its settings"
MENU=$(nshot waitfor:"Add Setup" "click:As spoken@list item" waitfor:"Delete Setup" \
    "$CHIP" waitfor:"Model Settings" dump 2>&1)
if grep -q "Change the Shared Model" <<<"$MENU" \
    && grep -q "Same as everyone" <<<"$MENU" \
    && grep -q "'$LABEL'" <<<"$MENU" && grep -q "'Fake'" <<<"$MENU" \
    && ! grep -qi "snap" <<<"$MENU"; then
    echo "PASS: the menu lists both installed models, offers to change the shared one, names no snap"
else
    echo "FAIL: the model menu lacks a model or the switch, or names a snap"; FAILED=1
fi
# What the daemon talks to when asked to transcribe: a provider runs only
# once something connects to it, so stop both and see which one wakes.
serves() { # provider
    on "systemctl --user stop myna-server@$FAMILY.service myna-server@fake.service
        myna transcribe myna-shot/speech.wav >/dev/null 2>&1
        systemctl --user is-active myna-server@$1.service"
}
for chosen in fake $FAMILY; do
    other=$FAMILY; [ "$chosen" = "$FAMILY" ] && other=fake
    label=$LABEL; [ "$chosen" = fake ] && label=Fake
    # A press while the window's first discovery runs is dropped: ask again.
    stored=''
    for attempt in 1 2 3; do
        nshot waitfor:"Add Setup" "click:As spoken@list item" waitfor:"Delete Setup" \
            "$CHIP" waitfor:"Model Settings" "click:Change the Shared Model" \
            "click:$label@radio button" "shot:$S/02-switched-$chosen.png" >/dev/null 2>&1
        if on "for _ in \$(seq 50); do grep -qx \"speech-model='myna-$chosen'\" $STORE && exit 0; sleep 0.2; done; exit 1" >/dev/null 2>&1; then
            stored=1; echo "switched to $label on attempt $attempt"; break
        fi
    done
    [ -n "$stored" ] || { echo "FAIL: switching the shared model to $label"; FAILED=1; }
    assert_on "the shared model is stored as $chosen" "grep -qx \"speech-model='myna-$chosen'\" $STORE"
    if serves "$chosen" >/dev/null 2>&1 && ! on "systemctl --user is-active myna-server@$other.service" >/dev/null 2>&1; then
        echo "PASS: the daemon transcribes on $label and wakes no other provider"
    else
        echo "FAIL: the daemon did not use $label"; FAILED=1
    fi
done
PLUGINS=$(nshot waitfor:"Add Setup" "click:Plugins@list item" waitfor:"Speech Models" dump 2>&1)
if ! grep -q "In use" <<<"$PLUGINS"; then
    echo "FAIL: Plugins shows no model in use"; FAILED=1
elif printf '%s' "$PLUGINS" | grep -qE "\[(push )?button\] '(Install|Remove|Connect|Uninstall)"; then
    echo "FAIL: Plugins offers Install, Remove or Connect"; FAILED=1
    printf '%s\n' "$PLUGINS" | grep -E "\[(push )?button\] '(Install|Remove|Connect|Uninstall)"
else
    echo "PASS: Plugins offers no Install, Remove or Connect"
fi
if grep -qi "snap" <<<"$PLUGINS"; then
    echo "FAIL: Plugins names a snap"; FAILED=1
else
    echo "PASS: Plugins names no snap"
fi

step 4 "Model Settings shows the backend's file, and an edit lands in it"
# The file holds no sleep-idle-seconds: the row shows the server's default,
# and an edit adds the key.
assert_on "the file does not hold the key the page is about to show" "! grep -q sleep-idle-seconds $FILE"
# Model Settings loads from the daemon after it shows; its rows scroll.
# A press while the window's first discovery runs is dropped: ask again.
edited=''
for attempt in 1 2 3; do
    if nshot waitfor:"Add Setup" "click:As spoken@list item" waitfor:"Delete Setup" \
        "click:speech model, choose another or open its settings" "popclick:Model Settings" \
        "waittext:$ROW@text=300" shot:$S/03-model-settings.png \
        "click:$ROW@text" "key:ctrl+a" "type:450" key:Return \
        "$(poll "grep -qx 'sleep-idle-seconds = 450' $FILE")" shot:$S/04-applied.png; then
        edited=1; break
    fi
done
[ -n "$edited" ] || { echo "FAIL: the Model Settings edit"; FAILED=1; }
assert_on "the edit is in the backend's file" "grep -qx 'sleep-idle-seconds = 450' $FILE"
assert_on "the file's comment and its other keys are kept" "grep -qx '# mine' $FILE && grep -qx 'streaming = true' $FILE"

step 5 "Settings never reached for snapd, pkexec or modelctl"
assert_on "nothing connected where snapd's socket would be" '[ ! -s myna-shot/out/snapd-trap.log ]'
assert_on "Settings ran no pkexec, snap or modelctl" '! grep -qiE "pkexec|modelctl|snapd" myna-shot/out/app.log'
assert_on "Settings logged no GTK critical" \
    '. myna-shot/dictation-lib.sh; ! without_finalized_burst myna-shot/out/app.log | grep -q CRITICAL'

# Settings runs under gdb with criticals fatal (MYNA_CATCH_CRITICAL, see
# shot.sh): a critical stops it there and the backtrace is kept. The startup
# burst of task settings-startup-gobject-critical-xfce lands here.
assert_on "Settings never trapped on a GLib critical (backtraces in the artifacts)" \
    '! ls myna-shot/out/critical-backtrace-*.txt >/dev/null 2>&1'

suite_status
