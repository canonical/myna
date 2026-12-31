#!/bin/bash
# Install or remove the whole Myna stack with no packaging system: binaries,
# schemas (XML beside the compiled file), systemd user units, desktop files,
# translations, the Shell extension and a Python environment per speech
# family. Every other packaging that is not a snap installs through this and
# nothing else (.kb/packaging-agnostic-core.md). Models are not installed:
# `myna-models`, which this installs, fetches them.
#
#   install/install.sh install [PART...]|uninstall
#
# PART is binaries units schemas desktop extension onnxruntime text models venvs;
# without one, all of them (the tests install a few).
#
# Environment: PREFIX (/usr/local), DESTDIR, BIN_DIR (client/target/release,
# already built), FAMILIES (speech families that get a venv; empty for none;
# `fake` adds the scripted test double),
# MYNA_VERSION (dev/version.sh's, for a tree with no git history),
# BINARIES (the programs to install, default all), SYSCONFDIR (/etc), PYTHON (python3), UV (uv), COMPILE_SCHEMAS (1; a packaging that merges
# schemas compiles them itself), QUALCOMM_NPU (1 on a Snapdragon X laptop without DESTDIR,
# else 0: whether parakeet gets what its NPU engine needs), LDD (ldd), CHECK_RUNTIME (1 without DESTDIR, 0 with:
# whether to warn about system packages the installed programs need and the machine
# lacks). `install` records every path in $PREFIX/share/myna/install-manifest;
# `uninstall` removes exactly those. The packages are listed in .kb/install.md.
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
PREFIX=${PREFIX:-/usr/local}
DESTDIR=${DESTDIR:-}
BINDIR=${BINDIR:-$PREFIX/bin}
LIBDIR=${LIBDIR:-$PREFIX/lib}
LIBEXECDIR=${LIBEXECDIR:-$PREFIX/libexec}
DATADIR=${DATADIR:-$PREFIX/share}
BIN_DIR=${BIN_DIR:-${CARGO_TARGET_DIR:-$root/client/target}/release}
FAMILIES=${FAMILIES-whisper parakeet nemotron indicconformer funasr}
PYTHON=${PYTHON:-python3}
UV=${UV:-uv}
COMPILE_SCHEMAS=${COMPILE_SCHEMAS:-1}
LDD=${LDD:-ldd}
CHECK_RUNTIME=${CHECK_RUNTIME:-$([ -n "$DESTDIR" ] && echo 0 || echo 1)}
# The NPU of a Snapdragon X is the remoteproc named cdsp.
has_cdsp() { grep -qsx cdsp /sys/class/remoteproc/*/name; }
QUALCOMM_NPU=${QUALCOMM_NPU:-$([ -z "$DESTDIR" ] && [ "$(uname -m)" = aarch64 ] && has_cdsp && echo 1 || echo 0)}
[[ " $FAMILIES " == *" parakeet "* ]] || QUALCOMM_NPU=0
# XDG_CONFIG_DIRS searches /etc/xdg, not /usr/local/etc/xdg.
SYSCONFDIR=${SYSCONFDIR:-/etc}

# BINARIES names a subset: a packaging that ships Settings in its own package
# leaves myna-config out, and with it the HUD host.
read -ra binaries <<<"${BINARIES:-myna myna-desktop myna-hud myna-captions myna-config myna-text myna-piper myna-diarization}"

# Where `uninstall` finds what `install` wrote.
manifest=$DATADIR/myna/install-manifest

# Paths under DESTDIR, one per line: "f path" (a file or symlink) or
# "d path" (a directory owned whole, removed recursively).
records=$(mktemp)
trap 'rm -f "$records"' EXIT

dest() { printf '%s%s' "$DESTDIR" "$1"; }

# put MODE SRC PATH: install one file and record it.
put() {
    install -Dm"$1" "$2" "$(dest "$3")"
    echo "f $3" >>"$records"
}

# subst SRC PATH [MODE]: install a template with the install directories filled in.
subst() {
    mkdir -p "$(dirname "$(dest "$2")")"
    sed -e "s|@BINDIR@|$BINDIR|g" -e "s|@LIBDIR@|$LIBDIR|g" \
        -e "s|@LIBEXECDIR@|$LIBEXECDIR|g" -e "s|@DATADIR@|$DATADIR|g" "$1" >"$(dest "$2")"
    chmod "${3:-644}" "$(dest "$2")"
    echo "f $2" >>"$records"
}

# The install itself needs these, so a part that lacks its tool fails before
# anything is written, naming the package.
check_install_tools() {
    local part missing=()
    for part in "$@"; do
        case $part in
        schemas) [ "$COMPILE_SCHEMAS" != 1 ] || command -v glib-compile-schemas >/dev/null || missing+=("glib-compile-schemas (libglib2.0-bin)") ;;
        desktop) command -v msgfmt >/dev/null || missing+=("msgfmt (gettext)") ;;
        venvs) [ -z "$FAMILIES" ] || command -v "$UV" >/dev/null || missing+=("$UV (uv)") ;;
        esac
    done
    [ ${#missing[@]} -eq 0 ] || { printf 'install: needs %s\n' "${missing[@]}" >&2; exit 1; }
}

# The installed programs run these; a machine that lacks one gets a warning
# now rather than a failure in a session.
soname_package() {
    case $1 in
    libgtk4-layer-shell.so.*) echo libgtk4-layer-shell0 ;;
    *) echo "the package that provides $1" ;;
    esac
}

check_runtime() {
    local bin line lib
    warn() { echo "install: warning: $*" >&2; }
    command -v gst-launch-1.0 >/dev/null ||
        warn "gstreamer1.0-tools is missing: myna transcribe cannot decode a file"
    command -v gst-discoverer-1.0 >/dev/null ||
        warn "gstreamer1.0-plugins-base-apps is missing: myna transcribe cannot decode a file"
    if command -v gst-inspect-1.0 >/dev/null; then
        gst-inspect-1.0 --exists decodebin ||
            warn "gstreamer1.0-plugins-base is missing: myna transcribe cannot decode a file"
        gst-inspect-1.0 --exists wavparse ||
            warn "gstreamer1.0-plugins-good is missing: myna transcribe cannot decode a file"
    fi
    command -v espeak-ng >/dev/null || warn "espeak-ng is missing: myna-piper cannot speak"
    for bin in "${binaries[@]/#/$BINDIR/}" "$LIBEXECDIR/myna-config/myna-hud-host"; do
        while read -r line; do
            lib=${line%% *}
            warn "$bin needs $lib, which is not installed: install $(soname_package "$lib")"
        done < <("$LDD" "$(dest "$bin")" 2>/dev/null | grep 'not found' || true)
    done
    return 0
}

install_binaries() {
    local bin
    for bin in "${binaries[@]}"; do
        [ -x "$BIN_DIR/$bin" ] || { echo "install: $BIN_DIR/$bin is not built (make install-build)" >&2; exit 1; }
        put 755 "$BIN_DIR/$bin" "$BINDIR/$bin"
    done
    [[ " ${binaries[*]} " != *" myna-config "* ]] ||
        put 755 "$BIN_DIR/myna-hud-host" "$LIBEXECDIR/myna-config/myna-hud-host"
}

# The fetcher is Python (a Rust one would need an HTTP stack, and the daemon
# crates stay offline): its package, with the registry beside the code, under
# lib/myna/python, and a launcher that runs it with the system python3.
install_models() {
    local rel
    (cd "$root/server/src" && find myna/models -type f \( -name '*.py' -o -name '*.json' \)) | while read -r rel; do
        put 644 "$root/server/src/$rel" "$LIBDIR/myna/python/$rel"
    done
    subst "$root/install/bin/myna-models.in" "$BINDIR/myna-models" 755
}

install_units() {
    local unit name
    for unit in "$root"/install/systemd/user/*.in; do
        name=$(basename "$unit" .in)
        subst "$unit" "$LIBDIR/systemd/user/$name"
    done
    put 755 "$root/install/libexec/myna-provider-env" "$LIBEXECDIR/myna/myna-provider-env"
    [ "$QUALCOMM_NPU" != 1 ] || install_qualcomm_npu
}

# The parakeet service as its NPU engine needs it, access to the NPU for the
# person at the machine, and the command that sets the engine up.
install_qualcomm_npu() {
    subst "$root/install/qualcomm-npu/service.conf.in" \
        "$LIBDIR/systemd/user/myna-server@parakeet.service.d/qualcomm-npu.conf"
    put 644 "$root/install/qualcomm-npu/60-myna-qualcomm-npu.rules" \
        "$LIBDIR/udev/rules.d/60-myna-qualcomm-npu.rules"
    subst "$root/install/bin/myna-qualcomm-npu-setup.in" "$BINDIR/myna-qualcomm-npu-setup" 755
}

install_schemas() {
    local dir=$DATADIR/glib-2.0/schemas
    put 644 "$root/client/data/glib-2.0/schemas/com.canonical.Myna.Dictation.gschema.xml" \
        "$dir/com.canonical.Myna.Dictation.gschema.xml"
    if [ "$COMPILE_SCHEMAS" = 1 ]; then
        glib-compile-schemas "$(dest "$dir")"
        echo "f $dir/gschemas.compiled" >>"$records"
    fi
}

install_desktop() {
    local scratch icon
    scratch=$(mktemp -d)
    sh "$root/client/myna-config/build/install-translations.sh" "$root/client/myna-config/po" "$scratch" >/dev/null
    (cd "$scratch/usr/share" && find . -type f) | while read -r path; do
        put 644 "$scratch/usr/share/$path" "$DATADIR/${path#./}"
    done
    rm -rf "$scratch"
    # Settings' own autostart entry, which names the installed host binary.
    local autostart=$SYSCONFDIR/xdg/autostart/com.canonical.Myna.HudHost.desktop
    mkdir -p "$(dirname "$(dest "$autostart")")"
    sed "s|^Exec=.*|Exec=$LIBEXECDIR/myna-config/myna-hud-host|" \
        "$root/client/myna-config/data/com.canonical.Myna.HudHost.desktop" >"$(dest "$autostart")"
    echo "f $autostart" >>"$records"
    for icon in com.canonical.Myna.Config com.canonical.Myna; do
        put 644 "$root/client/data/icons/hicolor/scalable/apps/$icon.svg" \
            "$DATADIR/icons/hicolor/scalable/apps/$icon.svg"
    done
}

install_extension() {
    local scratch uuid version
    scratch=$(mktemp -d)
    version=${MYNA_VERSION:-$("$root/dev/version.sh")}
    uuid=$("$root/dev/stage-extension.sh" "$root/extensions/myna-shell" "$scratch" "$version")
    uuid=$(basename "$uuid")
    mkdir -p "$(dest "$DATADIR/gnome-shell/extensions")"
    cp -r "$scratch/$uuid" "$(dest "$DATADIR/gnome-shell/extensions/$uuid")"
    echo "d $DATADIR/gnome-shell/extensions/$uuid" >>"$records"
    rm -rf "$scratch"
}

install_onnxruntime() {
    local scratch
    scratch=$(mktemp -d)
    "$root/dev/stage-onnxruntime.sh" "$scratch" >/dev/null
    put 755 "$scratch/onnxruntime/lib/libonnxruntime.so" "$LIBDIR/myna/libonnxruntime.so"
    put 644 "$scratch/onnxruntime/doc/LICENSE" "$DATADIR/doc/myna/onnxruntime/LICENSE"
    put 644 "$scratch/onnxruntime/doc/ThirdPartyNotices.txt" "$DATADIR/doc/myna/onnxruntime/ThirdPartyNotices.txt"
    rm -rf "$scratch"
}

install_text_data() {
    local manifest_json
    for manifest_json in "$root"/text-snap/models/*/myna-text-model.json "$root"/translation-snap/models/*/myna-text-model.json; do
        [ -f "$manifest_json" ] || continue
        put 644 "$manifest_json" "$DATADIR/myna/text/catalog/$(basename "$(dirname "$manifest_json")")/myna-text-model.json"
    done
    put 644 "$root/client/myna-text/data/tasks.json" "$DATADIR/myna/text/catalog/tasks.json"
    (cd "$root/client/myna-text/data/builtin" && find . -type f) | while read -r path; do
        put 644 "$root/client/myna-text/data/builtin/$path" "$DATADIR/myna/text/models/${path#./}"
    done
}

# One environment per family, from server/uv.lock, so the daemon-side wheels
# match what the snaps ship. Entry-point scripts would carry DESTDIR in their
# shebang, so none stays: units run `bin/python -m myna.server`. uv caches a
# directory source by its pyproject, so `myna` is always rebuilt from the tree.
install_venvs() {
    local family venv
    for family in $FAMILIES; do
        venv=$LIBDIR/myna/$family
        # `fake` is the scripted test double: the base package, no extra.
        local extra=(--extra "$family")
        [ "$family" != fake ] || extra=()
        [ "$family$QUALCOMM_NPU" != parakeet1 ] || extra+=(--extra qualcomm-npu)
        UV_PROJECT_ENVIRONMENT=$(dest "$venv") "$UV" sync --project "$root/server" --frozen \
            --no-dev --no-editable --no-managed-python --reinstall-package myna \
            --python "$PYTHON" "${extra[@]}" >&2
        find "$(dest "$venv")/bin" -type f ! -name 'python*' -delete
        find "$(dest "$venv")" -name '*.pyc' -path '*__pycache__*' -delete 2>/dev/null || true
        echo "d $venv" >>"$records"
    done
}

do_install() {
    local part parts=("$@")
    [ $# -gt 0 ] || parts=(binaries units schemas desktop extension onnxruntime text models venvs)
    check_install_tools "${parts[@]}"
    for part in "${parts[@]}"; do
        case $part in
        binaries) install_binaries ;;
        units) install_units ;;
        schemas) install_schemas ;;
        desktop) install_desktop ;;
        extension) install_extension ;;
        onnxruntime) install_onnxruntime ;;
        text) install_text_data ;;
        models) install_models ;;
        venvs) install_venvs ;;
        *) echo "install: unknown part $part" >&2; exit 2 ;;
        esac
    done
    mkdir -p "$(dirname "$(dest "$manifest")")"
    echo "f $manifest" >>"$records"
    sort -u "$records" >"$(dest "$manifest")"
    echo "installed $(wc -l <"$(dest "$manifest")") entries under $DESTDIR$PREFIX"
    [ "$CHECK_RUNTIME" != 1 ] || [[ " ${parts[*]} " != *" binaries "* ]] || check_runtime
    [ "$QUALCOMM_NPU" != 1 ] || [ -n "$DESTDIR" ] || [[ " ${parts[*]} " != *" units "* ]] ||
        echo "this laptop has a Qualcomm NPU: $BINDIR/myna-qualcomm-npu-setup --help"
}

do_uninstall() {
    [ -f "$(dest "$manifest")" ] || { echo "uninstall: no $manifest, nothing to remove" >&2; exit 1; }
    local kind path
    while read -r kind path; do
        case $kind in
        f) rm -f -- "$(dest "$path")" ;;
        d) rm -rf --one-file-system -- "$(dest "$path")" ;;
        esac
        # Directories this install made go once empty, never above the prefix.
        local dir
        dir=$(dirname "$path")
        while [[ $dir == "$PREFIX"/* ]] && rmdir -- "$(dest "$dir")" 2>/dev/null; do
            dir=$(dirname "$dir")
        done
    done <"$(dest "$manifest")"
}

case ${1:-} in
install) shift; do_install "$@" ;;
uninstall) do_uninstall ;;
*) echo "usage: $0 install|uninstall" >&2; exit 2 ;;
esac
