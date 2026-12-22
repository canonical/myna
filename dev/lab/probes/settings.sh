#!/bin/bash
# Lab probe (dev/lab/check.sh --steps FILE): Myna Settings, driven through
# AT-SPI by the e2e suites' own driver. FILE holds one shot-driver.py step
# a line ('#' starts a comment line); its shot: steps land in out/, and
# out/failed.png shows the screen a failing step left.
cd ~/lab || exit 1
mkdir -p schemas && mv ./*.gschema.xml schemas/ || exit 1
# The VM's own libraries: nothing here is pushed to stand in for one.
unset LD_LIBRARY_PATH
mapfile -t steps < <(grep -v '^[[:space:]]*\(#\|$\)' settings.steps)
# As the suites do: on Xfce only the real display has the session's input
# method, without which Settings opens in onboarding.
display=xvfb
[ "$LAB_DESKTOP" != xubuntu ] || display=real
# A *.polkit file beside the steps names another answer (allow, stall...).
polkit=allow
for f in ./*.polkit; do [ ! -f "$f" ] || polkit=$(cat "$f"); done
./shot.sh --display $display --polkit "$polkit" "${steps[@]}"
rc=$?
if [ $rc = 0 ]; then echo "PASS: every step"; else echo "FAIL: the last step above (rc $rc)"; tail -20 out/app.log; fi
exit $rc
