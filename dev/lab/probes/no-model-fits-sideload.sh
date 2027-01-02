#!/bin/bash
# Lab probe: the parakeet server with no model fitting its engine, under
# confinement. Reaches the state the way a user does (use-engine nvidia-gpu
# installs the store's gpu-nvidia component and switches with no model), counts
# service starts before and after repacking the installed snap with this
# tree's scripts/server.sh (pass it with --files parakeet-snap/scripts/server.sh),
# then checks that a fitting model starts as before. Results in out/.
#
#   MYNA_LAB_HOST=chug dev/lab/check.sh --bin myna-config \
#     --probe dev/lab/probes/no-model-fits-sideload.sh \
#     --files parakeet-snap/scripts/server.sh --targets gnome:resolute --snapshot rig
cd ~/lab || exit 1
mkdir -p out sq-work
exec > out/no-model-fits-sideload.txt 2>&1
S=myna-parakeet C=myna-parakeet.parakeet
starts() { sudo journalctl -u "snap.$S.server.service" --since "$1" --no-pager | grep -c 'Started\|Starting'; }
state() {
    sudo "$C" status --format=json | jq -c '{engine, model, notices, services}'
    snap services "$S"
}
sudo snap refresh "$S" --channel=latest/edge/main 2>&1 | tail -2
sudo snap connect "$S:hardware-observe" 2>&1 || true
snap list "$S"
snap components "$S"
echo "##### BEFORE: store snap, engine with no model"
t0=$(date '+%F %T')
# The 1.5 GB component download can outlast any fixed timeout: let the change run.
sudo nohup "$C" use-engine nvidia-gpu --assume-yes </dev/null 2>&1 | tee use-engine.log >/dev/null &
for _ in $(seq 240); do
    sleep 5
    jobs -r | grep -q . || break
done
tail -5 use-engine.log
sleep 20
state
echo "starts since $t0: $(starts "$t0")"
sudo journalctl -u "snap.$S.server.service" --since "$t0" --no-pager | tail -6 | cut -c1-200

echo "##### repack with this tree's server.sh"
rev=$(snap list "$S" | awk -v s="$S" '$1==s {print $3}')
d=/var/lib/snapd/snaps
rm -rf sq-work/* && sudo unsquashfs -q -d sq-work/root "$d/${S}_$rev.snap"
grep -q 'No model for' server.sh || { echo "server.sh is not the new one"; exit 1; }
sudo cp server.sh sq-work/root/bin/server.sh
sudo chmod 755 sq-work/root/bin/server.sh
sudo mksquashfs sq-work/root sq-work/new.snap -noappend -comp xz -quiet
declare -A newest
for c in "$d/$S"+*.comp; do
    n=${c##*/}
    n=${n%_*.comp}
    newest[$n]=$(printf '%s\n' "$c" "${newest[$n]:-}" | sed '/^$/d' | sort -V | tail -1)
done
for n in "${!newest[@]}"; do
    echo "component: ${newest[$n]}"
    sudo cp "${newest[$n]}" "sq-work/$n.comp"
done
t1=$(date '+%F %T')
sudo snap install --dangerous sq-work/new.snap sq-work/*.comp 2>&1 | tail -5
sudo snap connect "$S:hardware-observe" 2>&1 || true
sleep 30
echo "##### AFTER (a): new server.sh, engine with no model"
snap list "$S"
state
echo "starts since $t1: $(starts "$t1")"
sudo journalctl -u "snap.$S.server.service" --since "$t1" --no-pager | tail -8 | cut -c1-220
echo "##### AFTER (b): what Settings reads"
sudo "$C" status --format=json | jq '.notices'

echo "##### AFTER (c): a fitting model starts as before"
t2=$(date '+%F %T')
sudo timeout -k 5 300 "$C" use-engine cpu --assume-yes </dev/null 2>&1 | tail -3
sleep 40
state
test -S /var/snap/$S/common/share/provider/myna.sock && echo "socket: present" || echo "socket: MISSING"
echo "starts since $t2: $(starts "$t2")"
sudo journalctl -u "snap.$S.server.service" --since "$t2" --no-pager | tail -5 | cut -c1-200
