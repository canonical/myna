#!/bin/bash
# The lane's VM: boot a copy of OUT/pc.img under QEMU, wait for snap
# seeding and the GNOME session, run commands in it, photograph it, stop it.
#
#   vm.sh OUT up          boot OUT/disk.img (a fresh copy of OUT/pc.img)
#   vm.sh OUT ssh CMD...  run CMD as the lab user (passwordless sudo)
#   vm.sh OUT put FILE... copy files to /tmp in the VM
#   vm.sh OUT shot PNG    screenshot through QMP
#   vm.sh OUT key QCODES  press a key chord through QMP (e.g. alt a)
#   vm.sh OUT down        stop QEMU (also safe when it is not running)
#
# Same QEMU shape as ubuntu-core-desktop's own boot gate: virtio-vga with
# no GL (llvmpipe in the guest), so it needs no render node; KVM when
# /dev/kvm is writable, else TCG. SSH_PORT (default 2223) is forwarded.
set -euo pipefail

here_vm=$(cd "$(dirname "$0")" && pwd)/$(basename "$0")
out=$(cd "$1" && pwd)
cmd=$2
shift 2
port=${SSH_PORT:-2223}
pidfile=$out/qemu.pid
qmp=$out/qmp.sock

ssh_vm() {
    ssh -p "$port" -i "$out/key" -o IdentitiesOnly=yes -o BatchMode=yes \
        -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null \
        -o LogLevel=ERROR -o ConnectTimeout=5 lab@127.0.0.1 "$@" </dev/null
}

running() { [ -s "$pidfile" ] && kill -0 "$(cat "$pidfile")" 2>/dev/null; }

# wait_for SECONDS WHAT REMOTE-COMMAND: poll the command over SSH until it
# succeeds. A failed probe (the guest busy in its first boot, sshd not yet
# or briefly not answering) is retried, never taken as the verdict; only the
# deadline is. On failure say what was awaited, with the last probe's error
# and the serial console's tail.
wait_for() {
    local deadline=$((SECONDS + $1)) what=$2 err=$out/ssh-probe.err
    shift 2
    until timeout 30 "$here_vm" "$out" ssh "$@" 2>"$err" >/dev/null; do
        running || { echo "QEMU exited waiting for $what; serial tail:" >&2; tail -n 30 "$out/serial.log" >&2; return 1; }
        if [ $SECONDS -ge "$deadline" ]; then
            echo "no $what after $(( $1 / 60 )) min; last probe: $(tail -n 2 "$err" | tr '\n' ' ')" >&2
            tail -n 30 "$out/serial.log" >&2
            return 1
        fi
        sleep 5
    done
}

qmp_cmd() {
    python3 -I - "$qmp" "$@" <<'PY'
import json, socket, sys
s = socket.socket(socket.AF_UNIX)
s.connect(sys.argv[1])
f = s.makefile("rw")
f.readline()
for line in ['{"execute": "qmp_capabilities"}', sys.argv[2]]:
    f.write(line + "\n"); f.flush()
    while True:
        r = json.loads(f.readline())
        if "event" not in r:
            break
    if "error" in r:
        sys.exit(r["error"]["desc"])
PY
}

case $cmd in
up)
    running && { echo "already running"; exit 0; }
    cp --sparse=always --reflink=auto "$out/pc.img" "$out/disk.img"
    accel=(-accel tcg -cpu max)
    [ -w /dev/kvm ] && accel=(-enable-kvm -cpu host)
    ovmf=/usr/share/ovmf/OVMF.fd
    [ -e "$ovmf" ] || ovmf=/usr/share/OVMF/OVMF_CODE_4M.fd
    rm -f "$qmp"
    qemu-system-x86_64 "${accel[@]}" -m "${VM_MEMORY:-6144}" -smp "${VM_CPUS:-4}" \
        -bios "$ovmf" \
        -drive "file=$out/disk.img,if=virtio,format=raw,cache=unsafe" \
        -device virtio-vga -display none \
        -device qemu-xhci -device usb-tablet \
        -audiodev none,id=snd0 -device ich9-intel-hda -device hda-duplex,audiodev=snd0 \
        -netdev "user,id=net0,hostfwd=tcp:127.0.0.1:$port-:22" \
        -device virtio-net-pci,netdev=net0 \
        -qmp "unix:$qmp,server=on,wait=off" \
        -serial "file:$out/serial.log" \
        -daemonize -pidfile "$pidfile"
    wait_for 900 "SSH" true || exit 1
    wait_for 600 "finished snap seeding" 'systemctl is-active --quiet snapd.seeded' || exit 1
    wait_for 300 "GNOME session" 'pgrep -u lab -x gnome-shell >/dev/null' || exit 1
    # The Shell process exists before it serves clients: a GTK app started in
    # between dies with "Gtk couldn't be initialized" (field, hud).
    wait_for 300 "the Wayland socket" 'test -S /run/user/1000/wayland-0' || exit 1
    # An idle session locks, and then no text field has focus.
    ssh_vm 'snap run --shell ubuntu-desktop-session.gnome-shell -c "gsettings set org.gnome.desktop.session idle-delay 0; gsettings set org.gnome.desktop.screensaver lock-enabled false"' >/dev/null 2>&1 \
        || echo "warning: could not turn off the idle lock" >&2
    echo "VM up on port $port"
    ;;
ssh) ssh_vm "$@" ;;
put)
    scp -q -P "$port" -i "$out/key" -o IdentitiesOnly=yes -o BatchMode=yes \
        -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null -o LogLevel=ERROR \
        "$@" lab@127.0.0.1:/tmp/
    ;;
shot)
    running || exit 1
    qmp_cmd "{\"execute\": \"screendump\", \"arguments\": {\"filename\": \"$(realpath -m "$1")\", \"format\": \"png\"}}"
    ;;
key)
    running || exit 1
    keys=$(python3 -I - "$@" <<'PY'
import json, sys
print(json.dumps({"execute": "send-key", "arguments": {
    "keys": [{"type": "qcode", "data": key} for key in sys.argv[1:]],
    "hold-time": 100}}))
PY
)
    qmp_cmd "$keys"
    sleep 0.2
    ;;
down)
    running || exit 0
    ssh_vm 'sudo systemctl poweroff' 2>/dev/null || true
    for _ in $(seq 60); do running || exit 0; sleep 1; done
    kill "$(cat "$pidfile")" 2>/dev/null || true
    ;;
*) echo "usage: vm.sh OUT up|ssh|put|shot|key|down" >&2; exit 2 ;;
esac
