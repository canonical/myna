#!/usr/bin/env bash
# Helpers sourced by inner.sh, inside the nested session: the Shell's
# Eval, a virtual pointer and keyboard, the stand-in daemon's state.
# shellcheck disable=SC2329,SC2016,SC2086
# helpers sourced by scenarios (inside the nested session)
evq() { ev "$1" | python3 -c 'import sys,ast,json
t=sys.stdin.read().strip().replace("(true,","(True,",1).replace("(false,","(False,",1)
ok,v=ast.literal_eval(t)
print(json.loads(v) if ok and v.startswith("\"") else v)'; }
actors() { evq "(() => { const out=[]; const walk=a=>{ const s=('style' in a)?(a.style||''):''; let k=null; if (s.includes('background-color: #2f2f2f') && a.width>150) k='box'; else if (a.width===26 && a.get_children().length===2 && a.reactive) k='corner'; else if (s.includes('rgba(30, 30, 30')) k=a.width<40?'close':'pill'; if (k && a.visible) out.push([k,a.x,a.y,a.width,a.height,a.reactive,Math.round(a.opacity)]); a.get_children().forEach(walk);}; walk(global.stage); return JSON.stringify(out); })()"; }
vp_init() { ev "(() => { const C=imports.gi.Clutter; global._vp = global.stage.context.get_backend().get_default_seat().create_virtual_device(C.InputDeviceType.POINTER_DEVICE); return 'vp'; })()" >/dev/null; }
mv() { ev "global._vp.notify_absolute_motion(imports.gi.GLib.get_monotonic_time(), $1, $2)" >/dev/null; sleep 0.15; }
press() { ev "global._vp.notify_button(imports.gi.GLib.get_monotonic_time(), imports.gi.Clutter.BUTTON_PRIMARY, imports.gi.Clutter.ButtonState.PRESSED)" >/dev/null; sleep 0.15; }
release() { ev "global._vp.notify_button(imports.gi.GLib.get_monotonic_time(), imports.gi.Clutter.BUTTON_PRIMARY, imports.gi.Clutter.ButtonState.RELEASED)" >/dev/null; sleep 0.2; }
focus() { evq "(() => { const w=global.display.focus_window; return w ? w.get_title()+' fullscreen='+w.is_fullscreen() : 'none'; })()"; }
setstate() { echo "$1" > "$STATE"; sleep 0.6; }
kb_init() { ev "(() => { const C=imports.gi.Clutter; global._kb = global.stage.context.get_backend().get_default_seat().create_virtual_device(C.InputDeviceType.KEYBOARD_DEVICE); return 'kb'; })()" >/dev/null; }
esc() { ev "global._kb.notify_keyval(imports.gi.GLib.get_monotonic_time(), imports.gi.Clutter.KEY_Escape, imports.gi.Clutter.KeyState.PRESSED)" >/dev/null; sleep 0.1; ev "global._kb.notify_keyval(imports.gi.GLib.get_monotonic_time(), imports.gi.Clutter.KEY_Escape, imports.gi.Clutter.KeyState.RELEASED)" >/dev/null; sleep 0.5; }
cap() { python3 -c 'import json,sys,os
id,name,status,msg,text,stable=sys.argv[1:7]
t=text.encode()
print(json.dumps({"id":id,"name":name,"source":os.environ.get("SRC",""),"stream":os.environ.get("STR",""),"status":status,"message":msg,"text":text,"stable":len(text[:int(stable)].encode()) if stable.lstrip("-").isdigit() else 0,**({"playing":os.environ["PLAYING"]=="true"} if "PLAYING" in os.environ else {})}))' "$@"; }
warm() { mv 960 500; mv 970 505; mv 980 510; esc; esc; }
activate_video() { ev "global.get_window_actors().map(a=>a.meta_window).find(w=>w.get_title()=='fake-video')?.activate(global.get_current_time())" >/dev/null; sleep 1; }
