# shellcheck shell=bash
# Helpers for the Flatpak lab probes (flatpak-vm.sh runs them in a prepared
# VM that has flatpak and the runtime). Sourced from ~/lab as the desktop user.
mkdir -p out
RUNTIME=${FLATPAK_RUNTIME:-25.08}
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
    rm -rf app repo
    mkdir -p app/files/bin
    cp "$@" app/files/bin/
    cat > app/metadata <<M
[Application]
name=$appid
runtime=org.freedesktop.Platform/x86_64/$RUNTIME
sdk=org.freedesktop.Sdk/x86_64/$RUNTIME
command=$command
M
    flatpak build-finish app >> out/flatpak-setup.log 2>&1 \
        && flatpak build-export repo app >> out/flatpak-setup.log 2>&1 \
        && { flatpak --user remote-add --if-not-exists --no-gpg-verify local "file://$PWD/repo" >> out/flatpak-setup.log 2>&1; true; } \
        && flatpak --user install -y --noninteractive --reinstall local "$appid" >> out/flatpak-setup.log 2>&1
}
