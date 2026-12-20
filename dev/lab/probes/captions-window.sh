#!/bin/bash
# Lab probe (dev/lab/check.sh): the captions window over an app, with a fake
# daemon. Says where the window is, whether it keeps above the app and who
# has focus, and takes screenshots into out/.
cd ~/lab || exit 1
export GSK_RENDERER=cairo
[ "$LAB_DESKTOP" = kde ] || export GDK_BACKEND=x11
shot() { if [ "$LAB_DESKTOP" = kde ]; then spectacle -b -n -f -o "$PWD/out/$1.png" 2>/dev/null; else import -window root "out/$1.png"; fi; }
wins() {
    if [ "$LAB_DESKTOP" = kde ]; then
        local t=w$RANDOM n
        cat > $t.js <<J
for (const w of workspace.stackingOrder) if (w.normalWindow) print("$t", w.resourceClass, Math.round(w.frameGeometry.x), Math.round(w.frameGeometry.y), Math.round(w.frameGeometry.width), Math.round(w.frameGeometry.height), "above="+w.keepAbove, "active="+w.active);
J
        n=$(gdbus call --session -d org.kde.KWin -o /Scripting -m org.kde.kwin.Scripting.loadScript "$PWD/$t.js" $t | tr -dc 0-9)
        gdbus call --session -d org.kde.KWin -o /Scripting/Script"$n" -m org.kde.kwin.Script.run >/dev/null
        for _ in $(seq 20); do journalctl --user -b --no-pager -o cat | grep -q "$t " && break; sleep 0.1; done
        journalctl --user -b --no-pager -o cat | grep -o "$t .*" | cut -d' ' -f2- | sort -u --stable -k1,1
        gdbus call --session -d org.kde.KWin -o /Scripting -m org.kde.kwin.Scripting.unloadScript $t >/dev/null; rm -f $t.js
    else
        local a w c
        a=$(xdotool getactivewindow 2>/dev/null)
        for w in $(xprop -root _NET_CLIENT_LIST_STACKING | grep -o "0x[0-9a-f]*"); do
            c=$(xprop -id "$w" WM_CLASS | sed 's/.*= //;s/[",]//g' | cut -d' ' -f1)
            case $c in xfce4-panel|xfdesktop) continue ;; esac
            eval "$(xdotool getwindowgeometry --shell $((w)))"
            echo "$c $X $Y $WIDTH $HEIGHT state=$(xprop -id "$w" _NET_WM_STATE | sed 's/.*= //;s/_NET_WM_STATE_//g') active=$([ "$a" = $((w)) ] && echo true || echo false)"
        done
    fi
}
up() { for _ in $(seq 80); do wins | grep -qi "$1" && return 0; sleep 0.25; done; echo "no window: $1"; return 1; }
say() { gdbus call --session -d com.canonical.Myna.Dictation -o /com/canonical/Myna/Dictation -m com.canonical.Myna.Dictation.Say "$1" "$2" >/dev/null; sleep 1; }

python3 fake-daemon.py > out/daemon.log 2>&1 &
for _ in $(seq 50); do gdbus introspect --session -d com.canonical.Myna.Dictation -o /com/canonical/Myna/Dictation 2>/dev/null | grep -q Say && break; sleep 0.1; done
say 2 ""
[ "$LAB_DESKTOP" = kde ] && app=kate || app=mousepad
$app >/dev/null 2>&1 & up "$app"; sleep 0.5
./myna-captions > out/captions.log 2>&1 & up captions || { cat out/captions.log; exit 1; }
echo "-- captions up:"; wins; shot 1-two
say 7 ""; echo "-- 7 speakers:"; wins; shot 2-seven
say 99 ""; sleep 4; echo "-- no captions:"; wins
say 2 ""; up captions; echo "-- captions back:"; wins; shot 3-back
pkill -x myna-captions; pkill -f fake-daemon.py; pkill -x "$app"
grep -v "Theme parser" out/captions.log | sort | uniq -c | head
