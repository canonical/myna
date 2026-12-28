# shellcheck shell=bash
# Helpers for the Flatpak lab probes (flatpak-vm.sh runs them in a prepared
# VM that has flatpak and the runtime). Sourced from ~/lab as the desktop user.
mkdir -p out
RUNTIME=${FLATPAK_RUNTIME:-25.08}
RUNTIME_ID=org.freedesktop.Platform
SDK_ID=org.freedesktop.Sdk
# FP_GNOME=49: the GNOME runtime (GTK 4 and libadwaita, which the HUD links),
# layered on the same freedesktop 25.08.
if [ -n "${FP_GNOME:-}" ]; then RUNTIME_ID=org.gnome.Platform SDK_ID=org.gnome.Sdk RUNTIME=$FP_GNOME; fi
log() { echo "[$(date +%T)] $*" | tee -a out/steps.log; }

# The session's input-method and display environment, as the e2e suites read it.
session_env() {
    local line
    while IFS= read -r line; do
        case $line in
            WAYLAND_DISPLAY=*|DISPLAY=*|XAUTHORITY=*|XDG_CURRENT_DESKTOP=*|XDG_SESSION_TYPE=*|GTK_IM_MODULE=*|QT_IM_MODULE=*|XMODIFIERS=*|XDG_DATA_DIRS=*)
                export "${line?}" ;;
        esac
    done < <(systemctl --user show-environment)
}

# build_app APPID COMMAND FILE...: a Flatpak of the files (binaries into bin/)
# on the runtime, installed for this user from a local repo.
build_app() {
    local appid=$1 command=$2; shift 2
    # FP_PREBUILT=1: the app is already installed (flatpak-vm.sh build, `make flatpak`).
    if [ -n "${FP_PREBUILT:-}" ]; then log "using the installed app $appid"; return 0; fi
    rm -rf app repo
    # FP_BASE=1: start from the VM's base build (flatpak-vm.sh base): the
    # Python runtime, the speech environment and its model.
    if [ -n "${FP_BASE:-}" ] && [ -d "$HOME/fp-base/app/files" ]; then cp -a "$HOME/fp-base/app" app; fi
    mkdir -p app/files/bin
    local f
    for f in "$@"; do
        case $f in
            *.so*) mkdir -p app/files/lib && cp "$f" app/files/lib/ ;;
            *) cp "$f" app/files/bin/ ;;
        esac
    done
    cat > app/metadata <<M
[Application]
name=$appid
runtime=$RUNTIME_ID/x86_64/$RUNTIME
sdk=$SDK_ID/x86_64/$RUNTIME
command=$command
M
    # dbus/*.service: service files the export carries (build-finish rewrites
    # their Exec to flatpak run). FINISH_ARGS: the app's own finish-args.
    if ls dbus/*.service >/dev/null 2>&1; then
        mkdir -p app/files/share/dbus-1/services
        cp dbus/*.service app/files/share/dbus-1/services/
    fi
    # *.provider: providers the daemon starts (--spawn-providers).
    if ls ./*.provider >/dev/null 2>&1; then
        mkdir -p app/files/share/myna/providers.d
        cp ./*.provider app/files/share/myna/providers.d/
    fi
    # shellcheck disable=SC2086 # FINISH_ARGS is a word list
    flatpak build-finish ${FINISH_ARGS:-} app >> out/flatpak-setup.log 2>&1 \
        && flatpak build-export repo app >> out/flatpak-setup.log 2>&1 \
        && { flatpak --user remote-add --if-not-exists --no-gpg-verify local "file://$PWD/repo" >> out/flatpak-setup.log 2>&1; true; } \
        && flatpak --user install -y --noninteractive --reinstall local "$appid" >> out/flatpak-setup.log 2>&1
}

STATE=$PWD/out/field.json
snapshot() {
    if [ "$LAB_DESKTOP" = kde ]; then spectacle -b -n -f -o "$PWD/out/$1.png" 2>/dev/null
    else ./portal-shot.sh "$PWD/out/$1.png" >/dev/null 2>&1 || import -window root "out/$1.png" 2>/dev/null; fi
}
typed() { jq -r .plain "$STATE" 2>/dev/null; }
clear_field() {
    gdbus call --session -d com.canonical.Myna.E2eField -o /com/canonical/Myna/E2eField \
        -m org.freedesktop.Application.ActivateAction clear '[]' '{}' >/dev/null
    gdbus call --session -d com.canonical.Myna.E2eField -o /com/canonical/Myna/E2eField \
        -m org.freedesktop.Application.ActivateAction focus '[<"plain">]' '{}' >/dev/null
    sleep 1
}


# field_up: the e2e field app, focused and empty, in the session (a virtual
# keyboard first on GNOME, where a fresh session shows the Overview).
# shellcheck disable=SC2024 # the logs are the user's own, sudo runs only the command
field_up() {
    # A fresh GNOME session shows the Activities overview, which takes every key.
    if [ "$LAB_DESKTOP" = gnome ]; then
        mkfifo keys.fifo
        sudo setsid python3 uinput-keys.py keys.fifo > out/uinput.log 2>&1 < /dev/null &
        for _ in $(seq 100); do grep -qx ready out/uinput.log 2>/dev/null && break; sleep 0.1; done
        timeout 5 sh -c 'echo escape > keys.fifo'
        sleep 1
    fi
    log "desktop=$LAB_DESKTOP uid=$(id -u) ibus=$(pgrep -x ibus-daemon | tr '\n' ' ')"
    { echo "IBUS_ADDRESS=$IBUS_ADDRESS"; ls -la ~/.config/ibus/bus; cat ~/.config/ibus/bus/*; ibus version; flatpak --version; } > out/host.txt 2>&1
    # The bare Xubuntu image has no GTK4 bindings; the rig snapshot does.
    python3 -c "import gi; gi.require_version('Gtk', '4.0')" 2>/dev/null \
        || sudo apt-get install -y -q gir1.2-gtk-4.0 > out/apt-gtk4.log 2>&1
    FIELD_ARGS=()
    if [ "$LAB_DESKTOP" = kde ]; then
        # Plasma: IBus must be KWin's input method (what Settings runs), and the
        # field is Qt, the toolkit of Plasma's own apps.
        python3 -c "import PyQt6" 2>/dev/null || sudo apt-get install -y -q python3-pyqt6 > out/apt-qt.log 2>&1
        pgrep -u "$(id -u)" -x ibus-daemon >/dev/null || timeout 60 ibus start --type kde-wayland > out/ibus-start.log 2>&1
        FIELD_ARGS=(--qt)
    fi
    GTK_THEME=Adwaita python3 field-app.py "${FIELD_ARGS[@]}" "$STATE" > out/field-app.log 2>&1 &
    FIELD=$!
    log "field app pid $FIELD"
    for _ in $(seq 40); do [ -s "$STATE" ] && break; sleep 0.5; done
    clear_field
    log "field focus=$(jq -r .focus "$STATE") active=$(jq -r .active "$STATE")"
    snapshot 0-field-empty

}

# mic_up: the rig's virtual microphone as the default source, a speech clip
# looping into it (PLAYER is the loop's pid).
mic_default() {
    local mic
    mic=$(pw-dump | jq -er '.[] | select(.info.props["node.name"] == "myna-e2e-mic") | .id') || { log "no virtual mic in this VM"; return 1; }
    wpctl set-default "$mic"
}
# mic_up [CLIP]: the clip plays over and over, for probes that need audio for as long as they run.
mic_up() {
    mic_default || return 1
    ( while :; do pw-cat --playback --target myna-e2e-speaker "${1:-en-sentence.wav}" || sleep 1; done ) >/dev/null 2>&1 &
    PLAYER=$!
    log "clip player (subshell pid $PLAYER)"
}
# clip_once [CLIP]: the clip once, to the end.
clip_once() { pw-cat --playback --target myna-e2e-speaker "${1:-en-sentence.wav}"; }
mic_down() { kill "$PLAYER" 2>/dev/null; pkill -x pw-cat; }

# What the app runs with, and the flags every launch of it carries.
# shellcheck disable=SC2034 # used by the probes that source this
SPAWN=(--spawn-providers /app/engines)
