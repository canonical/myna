#!/bin/bash
# Lab probe (dev/lab/check.sh --bin myna-config, with shot.sh, shot-driver.py
# and the schema XML as --files): Myna Settings must fit a 1280x800 screen
# whatever page is open. Each page's window is measured as the X server has
# it, minus the shadow GTK draws inside it, against the screen and, where
# the desktop has a panel (Xfce), against its work area. The window keeps the
# size the app and the window manager give it, which the e2e suites do not
# (shot.sh sets 1100x800 unless SHOT_KEEP_SIZE). Xubuntu runs on the
# session's own display; the others on an Xvfb of the same size.
cd ~/lab || exit 1
mkdir -p schemas out && mv ./*.gschema.xml schemas/ || exit 1
unset LD_LIBRARY_PATH
export SHOT_SCREEN=${SHOT_SCREEN:-1280x800} SHOT_KEEP_SIZE=1
cat > fits.sh <<'FITS'
#!/bin/bash
wid=$(xdotool search --onlyvisible --name '^Myna Settings$' | head -n1)
[ -n "$wid" ] || { echo "FAIL: $1: no window"; exit 1; }
eval "$(xdotool getwindowgeometry --shell "$wid")"
ext=$(xprop -id "$wid" _GTK_FRAME_EXTENTS | sed -n 's/.*= //p')
IFS=', ' read -r l r t b <<< "${ext:-0,0,0,0}"
read -r sw sh <<< "$(xdotool getdisplaygeometry)"
echo "  raw ${WIDTH}x${HEIGHT} at $X,$Y; shadow l=$l r=$r t=$t b=$b"
ww=$((WIDTH - l - r)) wh=$((HEIGHT - t - b))
wx=$((X + l)) wy=$((Y + t))
read -r ax ay aw ah <<< "$(xprop -root _NET_WORKAREA | sed -n 's/.*= //p' | tr -d ',' | awk '{print $1, $2, $3, $4}')"
: "${aw:=$sw}" "${ah:=$sh}" "${ax:=0}" "${ay:=0}"
xprop -id "$wid" WM_NORMAL_HINTS | grep -i "minimum\|program" | sed "s/^/  /"
echo "$1: window ${ww}x${wh} at $wx,$wy; screen ${sw}x${sh}; work area ${aw}x${ah} at $ax,$ay"
if [ "$wx" -lt "$ax" ] || [ "$wy" -lt "$ay" ] \
    || [ $((wx + ww)) -gt $((ax + aw)) ] || [ $((wy + wh)) -gt $((ay + ah)) ]; then
    echo "FAIL: $1: the window runs outside the work area"; exit 1
fi
echo "PASS: $1 fits"
FITS
display=xvfb
[ "$LAB_DESKTOP" != xubuntu ] || display=real
./shot.sh --display $display --polkit allow \
    "waitfor:Add Setup" "sh:bash $PWD/fits.sh Dictation" \
    "tab:Captions" "wait:1" "sh:bash $PWD/fits.sh Captions" \
    "tab:Transcribe" "wait:1" "sh:bash $PWD/fits.sh Transcribe" \
    "tab:Diagnostics" "wait:1" "sh:bash $PWD/fits.sh Diagnostics" \
    "tab:Dictation" "click:As spoken@list item" "waitfor:Delete Setup" "wait:1" \
    "sh:bash $PWD/fits.sh 'a setup page'"
rc=$?
[ $rc = 0 ] || tail -20 out/app.log
exit $rc
