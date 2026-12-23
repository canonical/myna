#!/bin/bash
# Lab probe (GNOME only): e2e-tests/tools/cores.sh keeps a symbolised core
# when the Shell crashes, and nothing when it does not. Push cores.sh.
# shellcheck disable=SC2024 # the logs are the user's
cd ~/lab || exit 1
mkdir -p out
chmod +x cores.sh
FAIL=0
check() { if "${@:2}"; then echo "PASS: $1"; else echo "FAIL: $1"; FAIL=1; fi; }
sudo ./cores.sh arm > out/arm.log 2>&1
check "arm installs systemd-coredump" dpkg -s systemd-coredump
sudo ./cores.sh harvest out/cores-none > out/harvest-none.log 2>&1
check "no crash, nothing kept" test ! -e out/cores-none
sleep 20
shell=$(pgrep -u ubuntu -x gnome-shell)
echo "core limit: $(grep 'core file' /proc/"$shell"/limits)"
kill -SEGV "$shell"
for _ in $(seq 120); do sudo coredumpctl list --no-pager --no-legend gnome-shell 2>/dev/null | grep -q . && break; sleep 1; done
sleep 5
sudo ./cores.sh harvest out/cores > out/harvest.log 2>&1
check "a crash is listed" test -s out/cores/coredumpctl-list.txt
check "with a stack trace" grep -q "Stack trace" out/cores/coredumpctl-info.txt
head -60 out/cores/coredumpctl-info.txt 2>/dev/null
echo "frames with a function name: $(grep -cE '^\s+#[0-9]+ .* \(.*\)' out/cores/coredumpctl-info.txt 2>/dev/null)"
du -h out/cores 2>/dev/null
exit $FAIL
