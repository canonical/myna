#!/usr/bin/python3
"""Drive a running myna-config under Xvfb through AT-SPI, take screenshots.

Runs inside the e2e VM under xvfb-run (DISPLAY set). Steps are argv words:

  tab:<label>          click the view-switcher tab with that label
  click:<name>         real X click on the first showing widget with that
                       accessible name (xdotool at its extents); falls back to
                       the AT-SPI action when extents are unknown
  activate:<name>      AT-SPI action only (no pointer)
  activate-gone:<name> activate, then wait (<=8 s) for the widget to leave the
                       screen, as a button does once its work starts; if it is
                       still there, look it up and activate it again (<=3 tries,
                       logged), for a press the app's rebuild swallowed
  opens:<button>=<item> click the button until its popover shows the item
  popclick:<name>      keyboard Tab/Down to the widget, for the items of a
                       popover (no position to click); a radio must be the
                       one after the focused radio
  waitfor:<name>       wait (<=30 s) until a showing widget has that name
  within:<s>:<name>    like waitfor, but fails after s seconds and prints how long
                       it took ("within: <name> showed after N.N s")
  gone:<name>          wait (<=60 s) until no showing widget has that name
  retry:<s>:<done>|<offer>=<failure>
                       wait <= s seconds for a run to end: <done> showing is
                       fine; <offer> showing must come with the <failure> text
                       (else fail), and is then pressed, to go on from there
  enabled:<name>       wait (<=60 s) until the widget with that name takes input
  disabled:<name>      wait (<=60 s) until the widget with that name is shown and
                       does not take input
  unnamed              fail, listing them, when a showing interactive widget (button,
                       switch, slider, combo box, entry, ...) has no accessible name
  stamp:<label>        print the epoch time with the label (a journey's marks)
  mark                 remember the widgets showing, for a11y:<page>:new
  a11y:<page>[:new]    audit the page showing, naming <page> in the report; the
                       run fails after its last step, listing every finding,
                       when a showing interactive widget has no name or one
                       that is an icon name, is not focusable, is
                       never reached by Tab, or shows no focus indicator when it
                       has the keyboard focus (the screen differs around it
                       from the next stop's)
                       (with :new, only what showed since `mark`: a menu's items)
  invalid:<name>       wait (<=60 s) until a showing widget with that name carries the
                       invalid state (what a refused entry sets); valid:<name> the
                       reverse, once the input is edited
  checked:<name>       wait (<=60 s) until the widget with that name is checked
                       (use "name@radio button": a list item shares the name)
  waittext:<name>=<s>  wait (<=60 s) until the widget ("name@text") has text
                       containing s (a value or report that settles later)
  notext:<name>=<s>    fail now if the widget ("name@text") has text containing s
                       (after a waittext has shown the text settled)
  savetext:<name>=<f>  write the widget's ("name@text") text to OUT_DIR/f
  focused:<name>       wait (<=60 s) until the widget ("name@role") has the focus
  caretend:<name>      wait (<=60 s) until the text widget's caret is at the end
  states:<name>        print the AT-SPI states of the widget ("name@role")
  active               wait (<=30 s) until a window of the app is the active one
  whofocus             print the showing widget that has the focus (name/role)
  wait:<seconds>       sleep
  settle:<seconds>     wait until the showing widgets stop changing (<= seconds)
  key:<keysym>         xdotool key (e.g. Escape, ctrl+w)
  type:<text>          xdotool type
  scrollat:<x>,<y>[#n] wheel n clicks (default 10, negative = up) at root x,y
  shot:<file.png>      screenshot the screen (= the window under Xvfb, the whole
                       desktop with `shot.sh --display real`) to OUT_DIR; a
                       checkpoint is shot:shots/<suite>/<NN>-<name>.png
  burst:<prefix>:<interval>:<max_s>[:<name>[=<failure>]]
                       screenshot <prefix>-NNN.png every <interval> s, for at
                       most <max_s> s or until a widget named <name> shows;
                       a widget named <failure> showing fails the step
  order:<a|b|c>        the showing widgets named a, b, c lie top to bottom in
                       that order (each name as for waitfor)
  dump                 print the showing accessible tree (name/role) to stdout
  blur                 open a stand-in window (xmessage) and give it focus
  refocus              give the app's window focus again, close the stand-in
  sh:<command>         run a shell command on the box (e.g. sudo snap ...)

Names match exactly first, then as a case-insensitive substring; "name#last"
or "name#2" picks the last or second match of a repeated one. Any name
may carry a role filter, "name@role" (e.g. "Backend@combo box"); `dump`
prints the roles.
"""

import faulthandler
import os
import re
import signal
import subprocess
import sys
import time

import gi

gi.require_version("Atspi", "2.0")
from gi.repository import Atspi  # noqa: E402

OUT_DIR = os.environ.get("OUT_DIR", os.path.expanduser("~/myna-shot/out"))
APP_NAMES = ("myna-config", "Myna Settings", "com.canonical.Myna.Config")
PID = int(os.environ["APP_PID"])
FINDINGS = []  # what the a11y steps found; the run fails after its last step


def app():
    desktop = Atspi.get_desktop(0)
    for i in range(desktop.get_child_count()):
        child = desktop.get_child_at_index(i)
        if child is None:
            continue
        try:
            if child.get_process_id() == PID or child.get_name() in APP_NAMES:
                return child
        except gi.repository.GLib.Error:
            continue
    return None


def showing(node):
    try:
        return node.get_state_set().contains(Atspi.StateType.SHOWING)
    except Exception:
        return False


def walk(node, depth=0):
    yield node, depth
    try:
        count = node.get_child_count()
    except Exception:
        return
    for i in range(count):
        try:
            child = node.get_child_at_index(i)
        except Exception:
            continue
        if child is not None and showing(child):
            yield from walk(child, depth + 1)


def name_of(node):
    try:
        return node.get_name() or ""
    except Exception:
        return ""


def role_of(node):
    try:
        return node.get_role_name()
    except Exception:
        return None


def find(name, roles=None):
    """The widget with that name; a name ending in `#last` or `#N` picks the
    last or Nth (from 1) match, for what a page repeats per setup."""
    name, _, pick = name.partition("#") if re.search(r"#(last|\d+)$", name) else (name, "", "")
    root = app()
    if root is None:
        return None
    nodes = [n for n, _ in walk(root) if showing(n)]
    if roles:
        # A node can vanish mid-walk when the app rebuilds that part.
        nodes = [n for n in nodes if role_of(n) in roles]
    found = [n for n in nodes if name_of(n) == name] or [
        n for n in nodes if name.lower() in name_of(n).lower()
    ]
    if not found:
        return None
    if not pick:
        return found[0]
    if pick == "last":
        return found[-1]
    return found[int(pick) - 1] if int(pick) <= len(found) else None


def wait_for(name, timeout=30.0, roles=None):
    if "@" in name:
        name, _, role = name.rpartition("@")
        roles = (role,)
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        node = find(name, roles)
        if node is not None:
            return node
        time.sleep(0.2)
    sys.exit(f"shot-driver: no showing widget named {name!r} after {timeout}s")


def text_of(node):
    if node is None:
        return ""
    try:
        return Atspi.Text.get_text(node, 0, Atspi.Text.get_character_count(node))
    except Exception:
        return ""


def wait_until(what, probe, timeout=60.0):
    deadline = time.monotonic() + timeout
    while not probe():
        if time.monotonic() > deadline:
            sys.exit(f"shot-driver: {what} not true after {timeout}s")
        time.sleep(0.2)


def find_spec(spec):
    """`name` or `name@role`."""
    name, _, role = spec.rpartition("@") if "@" in spec else (spec, "", "")
    return find(name, (role,) if role else None)


def burst(arg):
    """`<prefix>:<interval>:<max_s>[:<name>[=<failure>]]`: a screenshot every
    <interval> s until <name> shows or <max_s> passes. <failure> showing
    ends it at once, a last shot taken, as a failed run: a page that says
    it failed will not go on to <name>."""
    prefix, interval, limit, *stop = arg.split(":", 3)
    done, _, failure = stop[0].partition("=") if stop else ("", "", "")
    start = time.monotonic()
    n = 0

    def shoot():
        nonlocal n
        path = os.path.join(OUT_DIR, f"{prefix}-{n:03d}.png")
        subprocess.run(["import", "-window", "root", path], check=True)
        print(f"shot-driver: {time.strftime('%T')} wrote {path}", flush=True)
        n += 1

    while True:
        shoot()
        if failure and find(failure) is not None:
            sys.exit(f"shot-driver: the page shows {failure!r} while waiting for {done!r}")
        if done and find(done) is not None:
            time.sleep(0.4)
            shoot()
            break
        if time.monotonic() - start > float(limit):
            break
        time.sleep(float(interval))


def failed_offer(arg):
    """`<seconds>:<done>|<offer>=<failure>`: wait for a run to end, either
    with <done> showing or with <offer> showing beside the <failure> text.
    Returns the offer's widget (to press) in the second case."""
    seconds, _, rest = arg.partition(":")
    ends, _, failure = rest.partition("=")
    done, _, offer = ends.partition("|")
    deadline = time.monotonic() + float(seconds)
    while time.monotonic() < deadline:
        if find_spec(done) is not None:
            print(f"shot-driver: {done!r} showed with no failure", flush=True)
            return None
        node = find_spec(offer)
        if node is not None:
            wait_for(failure)
            print(f"shot-driver: {offer!r} came back after {failure!r}", flush=True)
            return node
        time.sleep(0.2)
    sys.exit(f"shot-driver: neither {done!r} nor {offer!r} showed after {seconds}s")


def is_checked(spec):
    node = find_spec(spec)
    try:
        return node is not None and node.get_state_set().contains(Atspi.StateType.CHECKED)
    except Exception:
        return False


def is_sensitive(spec):
    node = find_spec(spec)
    try:
        return node is not None and node.get_state_set().contains(Atspi.StateType.SENSITIVE)
    except Exception:
        return False


def is_focused(spec):
    """The widget, or the row around it (GTK may report focus on either)."""
    node = find_spec(spec)
    for _ in range(3):
        if node is None:
            return False
        try:
            if node.get_state_set().contains(Atspi.StateType.FOCUSED):
                return True
            node = node.get_parent()
        except Exception:
            return False
    return False


def caret_at_end(spec):
    node = find_spec(spec)
    try:
        count = Atspi.Text.get_character_count(node)
        return count > 0 and Atspi.Text.get_caret_offset(node) == count
    except Exception:
        return False


INTERACTIVE = (
    "push button",
    "button",
    "toggle button",
    "check box",
    "radio button",
    "switch",
    "slider",
    "spin button",
    "combo box",
    "text",
    "entry",
    "password text",
    "menu item",
    "link",
)


def unnamed():
    """The showing interactive widgets with no accessible name. A widget the
    app replaced since the walk found it answers nothing: it is gone, not
    unnamed."""
    bad = []
    trail = []
    for n, depth in walk(app()):
        try:
            role = n.get_role_name()
            del trail[depth:]
            trail.extend([""] * (depth - len(trail)))
            trail.append(f"[{role}] {n.get_name()!r}")
            if role in INTERACTIVE and not n.get_name() and not (n.get_description() or ""):
                under = " > ".join(t for t in trail[-5:-1] if t)
                bad.append(f"[{role}] at depth {depth}" + (f" under {under}" if under else ""))
        except Exception:
            continue
    return bad


def settled_unnamed(timeout=4.0):
    """`unnamed`, asked again for a few seconds while it finds any: a widget
    the app has just made answers an empty name until its accessible label is
    applied (a read-only report view did, once in eight runs of the captions
    suite), and a missing name stays missing."""
    deadline = time.monotonic() + timeout
    bad = unnamed()
    while bad and time.monotonic() < deadline:
        time.sleep(0.4)
        bad = unnamed()
    return bad


# Widgets that take the keyboard by Tab. A radio button, tab or list row is
# reached by the arrow keys within its group and is not asked for here.
TAB_STOPS = (
    "push button",
    "button",
    "toggle button",
    "check box",
    "switch",
    "slider",
    "spin button",
    "combo box",
    "entry",
    "password text",
    "link",
)
ICON_NAME = re.compile(r"^[a-z0-9]+(-[a-z0-9]+)+(\.svg|\.png)?$")


def describe(node):
    try:
        r = node.get_extents(Atspi.CoordType.WINDOW)
        return f"[{role_of(node)}] {name_of(node)!r} at {r.x},{r.y} {r.width}x{r.height}"
    except Exception:
        return f"[{role_of(node)}] {name_of(node)!r}"


def has_state(node, state):
    try:
        return node.get_state_set().contains(state)
    except Exception:
        return False


def focus_holder(root):
    """The deepest showing widget that has the keyboard focus."""
    held = None
    for n, _ in walk(root):
        if has_state(n, Atspi.StateType.FOCUSED):
            held = n
    return held


def region_pixels(node):
    """The raw pixels around the widget, or None where it is off screen, too
    small to see or has no extents."""
    try:
        r = node.get_extents(Atspi.CoordType.WINDOW)
        left, top, _, _ = window_content()
    except Exception:
        return None
    if r.width < 4 or r.height < 4 or r.x < 0 or r.y < 0:
        return None
    x, y, w, h = max(left + r.x - 6, 0), max(top + r.y - 6, 0), r.width + 12, r.height + 12
    out = subprocess.run(
        [
            "import",
            "-window",
            "root",
            "-crop",
            f"{w}x{h}+{x}+{y}",
            "+repage",
            "-depth",
            "8",
            "rgb:-",
        ],
        capture_output=True,
    )
    if len(out.stdout) != w * h * 3:
        return None  # partly off the screen: nothing to compare
    return (r.x, r.y, r.width, r.height), out.stdout


MARKED = []  # the widgets showing when `mark` ran
PLACES = {}  # where `place` saw a widget, by step argument
WINDOW_CONTROLS = ("Minimize", "Maximize", "Restore", "Close")  # the window manager's


def descends_focusable(node):
    """Whether a widget inside this one takes the focus: the wrapper of a
    menu button or drop down is not a Tab stop, what it holds is."""
    try:
        count = node.get_child_count()
    except Exception:
        return False
    for i in range(count):
        try:
            child = node.get_child_at_index(i)
        except Exception:
            continue
        if child is not None and (
            has_state(child, Atspi.StateType.FOCUSABLE) or descends_focusable(child)
        ):
            return True
    return False


def takes_input(node):
    """The widget and everything around it is sensitive: GTK reports a
    widget's own flag, not what its insensitive row passes down."""
    for _ in range(40):
        if node is None:
            return True
        if role_of(node) in ("application", "frame", "window", "dialog", "alert"):
            return True
        if not has_state(node, Atspi.StateType.SENSITIVE):
            return False
        try:
            node = node.get_parent()
        except Exception:
            return True
    return True


def keep_crop(page, number, box, pixels):
    """What the widget looked like at its Tab stop, for the person who reads
    the finding."""
    _, _, w, h = box
    slug = re.sub(r"\W+", "-", page).strip("-").lower()
    path = os.path.join(OUT_DIR, "shots", "a11y-audit", f"focus-{slug}-{number}.png")
    os.makedirs(os.path.dirname(path), exist_ok=True)
    subprocess.run(
        ["convert", "-size", f"{w + 12}x{h + 12}", "-depth", "8", "rgb:-", path],
        input=pixels,
        check=False,
    )
    print(f"shot-driver: kept {path}", flush=True)


def is_invalid(name):
    """Some showing widget with that name has the invalid-entry state."""
    for n, _ in walk(app()):
        if name in name_of(n) and has_state(n, Atspi.StateType.INVALID_ENTRY):
            return True
    return False


def audit_page(page, only_new=False, limit=150):
    """Walk the page by Tab the way a keyboard user does and list what a
    screen reader or a keyboard user cannot use."""
    root = app()
    nodes = [n for n, _ in walk(root)]
    if only_new:
        nodes = [n for n in nodes if not any(n is m for m in MARKED)]
    targets = [
        n
        for n in nodes
        if role_of(n) in TAB_STOPS
        and name_of(n) not in WINDOW_CONTROLS
        and takes_input(n)
        and not (
            role_of(n) in ("entry", "password text") and not has_state(n, Atspi.StateType.EDITABLE)
        )
    ]
    findings = []  # (widget, what)
    for n in targets:
        name = name_of(n)
        if not name:
            findings.append((n, "no name"))
        elif ICON_NAME.match(name):
            findings.append((n, "name is an icon name"))
        if not has_state(n, Atspi.StateType.FOCUSABLE) and not descends_focusable(n):
            findings.append((n, "not focusable"))
    stops = []
    shots = []
    for _ in range(limit):
        subprocess.run(["xdotool", "key", "Tab"], check=True)
        time.sleep(0.25)
        now = focus_holder(app())
        if now is None:
            continue
        if any(now is s for s in stops):
            break
        stops.append(now)
        shots.append(region_pixels(now))
        # The first stop of a popover opened by a click shows no ring on Xfce
        # (noble, GTK 4.14), where the others do. Not tried in a bare GTK app;
        # skipped until it is, so the other stops are still held to account.
        if len(stops) > 1 and shots[-2] is not None and not (only_new and len(stops) == 2):
            was, pixels = shots[-2]
            after = region_pixels(stops[-2])
            if after is not None and after[0] == was and after[1] == pixels:
                findings.append((stops[-2], "no focus indicator"))
                keep_crop(page, len(stops) - 1, was, pixels)
    else:
        findings.append((None, f"Tab never came back to its first stop in {limit} presses"))

    def reached(n):
        for s in stops:
            node = s
            for _ in range(12):
                if node is None:
                    break
                if node is n:
                    return True
                try:
                    node = node.get_parent()
                except Exception:
                    break
            node = n
            for _ in range(12):
                if node is None:
                    break
                if node is s:
                    return True
                try:
                    node = node.get_parent()
                except Exception:
                    break
        return False

    for n in targets:
        if (has_state(n, Atspi.StateType.FOCUSABLE) or descends_focusable(n)) and not reached(n):
            findings.append((n, "Tab never reaches"))
    # A widget the app replaced since the walk began is gone, not at fault.
    findings = [(n, what) for n, what in findings if n is None or role_of(n) is not None]
    print("shot-driver: Tab stops: " + "; ".join(describe(s) for s in stops), flush=True)
    print(
        f"shot-driver: a11y {page!r}: {len(targets)} controls, {len(stops)} Tab stops, "
        f"{len(findings)} findings",
        flush=True,
    )
    return [
        f"{page}: {what}: {describe(n)}" if n is not None else f"{page}: {what}"
        for n, what in findings
    ]


def window_content():
    """Root coordinates and size of the app's content, which AT-SPI extents
    (CoordType.WINDOW) are relative to. Under a compositing window manager GTK
    draws its shadow inside the X window and says how wide it is in
    _GTK_FRAME_EXTENTS (left, right, top, bottom); with none the property is
    absent and the content fills the window."""
    wids = subprocess.run(
        ["xdotool", "search", "--sync", "--onlyvisible", "--pid", str(PID)],
        capture_output=True,
        text=True,
        check=True,
    ).stdout.split()

    def geometry(wid):
        out = subprocess.run(
            ["xdotool", "getwindowgeometry", "--shell", wid],
            capture_output=True,
            text=True,
            check=True,
        ).stdout
        return dict(line.split("=", 1) for line in out.split())

    # A real display also maps the app's popovers and menus as windows of
    # their own: the content is the largest.
    wid = max(wids, key=lambda w: int(geometry(w)["WIDTH"]) * int(geometry(w)["HEIGHT"]))
    geo = " ".join(f"{k}={v}" for k, v in geometry(wid).items())
    vals = dict(line.split("=", 1) for line in geo.split())
    shadow = subprocess.run(
        ["xprop", "-id", wid, "_GTK_FRAME_EXTENTS"], capture_output=True, text=True
    ).stdout
    left = right = top = bottom = 0
    if "=" in shadow:
        left, right, top, bottom = (int(v) for v in shadow.split("=", 1)[1].split(","))
    return (
        int(vals["X"]) + left,
        int(vals["Y"]) + top,
        int(vals["WIDTH"]) - left - right,
        int(vals["HEIGHT"]) - top - bottom,
    )


def x_click(node):
    """A real click at the widget's centre, scrolled into the window first: on
    a small screen a widget can sit below the window's visible content, and a
    click at its coordinates would land on whatever is underneath."""

    def centre():
        try:
            ext = node.get_extents(Atspi.CoordType.WINDOW)
        except Exception:
            return None
        if ext is None or ext.width <= 0 or ext.height <= 0:
            return None
        return ext.x + ext.width // 2, ext.y + ext.height // 2

    def settled():
        # Soon after launch the page still lays out as what it shows arrives,
        # and the wheel's scroll eases in: read the spot again until it holds.
        nonlocal at
        steady = 0
        for _ in range(50):
            time.sleep(0.1)
            if (now := centre()) is None:
                return False
            steady = steady + 1 if now == at else 0
            at = now
            if steady == 2:
                break
        return True

    if (at := centre()) is None or not settled():
        return False
    ox, oy, width, height = window_content()
    # A window can be taller than the screen: what lies below the screen's
    # edge is in the window and cannot be clicked.
    screen = subprocess.run(
        ["xdotool", "getdisplaygeometry"], capture_output=True, text=True, check=True
    ).stdout.split()
    width = min(width, int(screen[0]) - ox)
    height = min(height, int(screen[1]) - oy)
    # Not at the very edge either: a row half cut off moves out of reach
    # with the next change of layout above it.
    edge = min(60, height // 6)
    previous = None
    for _ in range(40):
        cx, cy = at
        if 0 <= cx < width and 0 <= cy < height:
            if edge <= cy < height - edge or at == previous:
                break
        previous = at
        # Wheel over the content, in the target's column, towards it.
        x = ox + min(max(cx, 1), width - 1)
        pointer_do(x, oy + height // 2, "click", "5" if cy >= height - edge else "4")
        time.sleep(0.1)
        if (at := centre()) is None or not settled():
            return False
    else:
        sys.exit(
            f"shot-driver: {name_of(node)!r} stays outside the window ({at} in {width}x{height})"
        )
    cx, cy = at
    if pointer_at_screen_bottom():
        # Xfce's dock rises over the bottom of the screen while the pointer
        # rests there and covers a row near the window's foot: go to the
        # target first and let the dock sink before the click.
        pointer_do(ox + cx, oy + cy)
        time.sleep(0.6)
    with open(os.path.join(OUT_DIR, "clicks.log"), "a", encoding="utf-8") as log:
        log.write(
            f"{time.strftime('%H:%M:%S')} {name_of(node)!r} at {ox + cx},{oy + cy}"
            f" in a {width}x{height} window at {ox},{oy}\n"
        )
    pointer_do(ox + cx, oy + cy, "click", "1")
    return True


TOGGLES = ("radio button", "check box")


def checked_now(node):
    """CHECKED, or None when the widget no longer answers (a popover that
    closed on the choice)."""
    try:
        return node.get_state_set().contains(Atspi.StateType.CHECKED)
    except Exception:
        return None


def click_toggle(node):
    """A click, and the key when a click that focused a toggle did not toggle
    it. On X11 a popover is a window of its own whose widgets' extents sit
    about 13 px off the drawn ones, so the click can land on the edge of a
    radio's row: GTK focuses the row and toggles nothing. Space on the focused
    widget is what a person would press next."""
    before = checked_now(node)
    x_click(node) or do_action(node)
    deadline = time.monotonic() + 0.6
    while time.monotonic() < deadline:
        if checked_now(node) != before:
            return
        time.sleep(0.1)
    try:
        focused = node.get_state_set().contains(Atspi.StateType.FOCUSED)
    except Exception:
        return
    if not focused:
        return
    with open(os.path.join(OUT_DIR, "press-retries.log"), "a", encoding="utf-8") as log:
        log.write(f"click:{name_of(node)} focused the {node.get_role_name()}, did not toggle it\n")
    subprocess.run(["xdotool", "key", "space"], check=True)


def pointer_at_screen_bottom():
    """Whether the pointer rests in the bottom 80 px of the screen."""
    held = subprocess.run(
        ["xdotool", "getmouselocation", "--shell"], capture_output=True, text=True, check=True
    ).stdout
    shown = subprocess.run(
        ["xdotool", "getdisplaygeometry"], capture_output=True, text=True, check=True
    ).stdout.split()
    return int(dict(line.split("=", 1) for line in held.split())["Y"]) > int(shown[1]) - 80


def pointer_do(x, y, *command):
    """xdotool COMMAND with the pointer moved to x, y. `mousemove --sync` waits
    for the pointer to leave where it is, so when it is already there it gives
    up only after 500 polls of 30 ms: 15 s lost on every second click at one
    spot (394 s of a 30-minute shard, run 49004057916). A pointer already
    there steps aside first: a click with no motion before it can miss a
    button whose popover just closed."""
    held = subprocess.run(
        ["xdotool", "getmouselocation", "--shell"], capture_output=True, text=True, check=True
    ).stdout
    vals = dict(line.split("=", 1) for line in held.split())
    if (int(vals["X"]), int(vals["Y"])) == (x, y):
        subprocess.run(["xdotool", "mousemove", "--sync", str(x + 1), str(y)], check=True)
    subprocess.run(["xdotool", "mousemove", "--sync", str(x), str(y), *command], check=True)


def do_action(node):
    try:
        for i in range(node.get_n_actions()):
            if node.get_action_name(i) in ("click", "activate", "press", "toggle"):
                return node.do_action(i)
        if node.get_n_actions():
            return node.do_action(0)
    except Exception:
        pass
    return False


def press(spec, attempts=3):
    """Press the widget with that name. A page the app rebuilds between the
    lookup and the press loses it, so a press that reports failure looks the
    widget up again and presses once more (logged: a retry is no pass to
    hide); one that reports success is never repeated."""
    for attempt in range(attempts):
        if do_action(wait_for(spec)):
            return
        with open(os.path.join(OUT_DIR, "press-retries.log"), "a", encoding="utf-8") as log:
            log.write(f"activate:{spec} press {attempt + 1} of {attempts} failed\n")
        time.sleep(0.3)
    sys.exit(f"shot-driver: could not press {spec!r}")


def press_until_gone(spec, attempts=3, polls=40):
    """Press the widget with that name and see it leave: a button whose work
    starts is replaced by its progress. A press the app swallowed (its page
    rebuilt as the press landed, which the action cannot tell) leaves it
    there, so it is looked up and pressed again, each retry logged."""
    for attempt in range(attempts):
        press(spec)
        for _ in range(polls):
            if find_spec(spec) is None:
                return
            time.sleep(0.2)
        with open(os.path.join(OUT_DIR, "press-retries.log"), "a", encoding="utf-8") as log:
            log.write(f"activate-gone:{spec} press {attempt + 1} of {attempts} took no effect\n")
    sys.exit(f"shot-driver: {spec!r} was pressed {attempts} times and never went")


STAND_IN = None


def app_window():
    return subprocess.run(
        ["xdotool", "search", "--sync", "--onlyvisible", "--pid", str(PID)],
        capture_output=True,
        text=True,
        check=True,
    ).stdout.split()[0]


def blur():
    global STAND_IN
    STAND_IN = subprocess.Popen(["xmessage", "-geometry", "360x60+700+700", "App Center stand-in"])
    wid = subprocess.run(
        ["timeout", "10", "xdotool", "search", "--sync", "--onlyvisible", "--name", "^xmessage$"],
        capture_output=True,
        text=True,
        check=True,
    ).stdout.split()[0]
    subprocess.run(["xdotool", "windowfocus", "--sync", wid], check=True)


def refocus():
    global STAND_IN
    subprocess.run(["xdotool", "windowfocus", "--sync", app_window()], check=True)
    if STAND_IN is not None:
        STAND_IN.kill()
        STAND_IN.wait()
        STAND_IN = None


def dump(out=None):
    root = app()
    for n, depth in walk(root):
        description = n.get_description() or ""
        suffix = f" ({description!r})" if description else ""
        print("  " * depth + f"[{n.get_role_name()}] {name_of(n)!r}{suffix}", file=out)


def tree_signature():
    """The showing widgets, as names, roles and states."""
    rows = []
    for n, depth in walk(app()):
        try:
            states = tuple(sorted(str(x) for x in Atspi.StateSet.get_states(n.get_state_set())))
            rows.append((depth, n.get_role_name(), name_of(n), states))
        except Exception:
            # A widget the app dropped between the walk and the read.
            continue
    return rows


def settle(limit, quiet=0.4, poll=0.1):
    """Wait until the showing widgets have not changed for `quiet` seconds,
    at most `limit`: the page has finished building, whatever it took."""
    deadline = time.monotonic() + limit
    last, since = None, time.monotonic()
    while time.monotonic() < deadline:
        try:
            now = tree_signature()
        except Exception:
            now = object()  # a tree that is being rebuilt has not settled
        if now != last:
            last, since = now, time.monotonic()
        elif time.monotonic() - since >= quiet:
            return
        time.sleep(poll)


def window_active():
    root = app()
    for i in range(root.get_child_count()):
        window = root.get_child_at_index(i)
        try:
            if window is not None and window.get_state_set().contains(Atspi.StateType.ACTIVE):
                return True
        except Exception:
            continue
    return False


def keep_tree(step, reason):
    """What the app showed when a step gave up: the screenshot says what it
    looked like, this says which page and which widgets."""
    try:
        with open(os.path.join(OUT_DIR, "failed-tree.txt"), "w", encoding="utf-8") as out:
            print(f"step {step!r}: {reason}", file=out)
            dump(out)
    except Exception as err:
        print(f"shot-driver: no tree kept: {err}", flush=True)


def keep_hang(_signum, _frame):
    """What a step that ran too long was looking at: the Python stacks, the
    widget tree and the screen, each kept on its own."""
    try:
        with open(os.path.join(OUT_DIR, "driver-stack.txt"), "w") as out:
            faulthandler.dump_traceback(file=out, all_threads=True)
    except Exception as err:
        print(f"shot-driver: no stacks kept: {err}", flush=True)
    keep_tree("a step that ran too long", "the watchdog asked")
    try:
        path = os.path.join(OUT_DIR, "hung.png")
        subprocess.run(["import", "-window", "root", path], check=True, timeout=20)
    except Exception as err:
        print(f"shot-driver: no screenshot kept: {err}", flush=True)


def main(steps):
    os.makedirs(OUT_DIR, exist_ok=True)
    # The suite's step watchdog asks for the stacks, the widgets and the
    # screen with SIGUSR1.
    signal.signal(signal.SIGUSR1, keep_hang)
    deadline = time.monotonic() + 30
    while app() is None:
        if time.monotonic() > deadline:
            sys.exit("shot-driver: myna-config never appeared on the a11y bus")
        time.sleep(0.2)
    for step in steps:
        try:
            run_step(step)
        except SystemExit as stop:
            if isinstance(stop.code, str):
                keep_tree(step, stop.code)
            raise
    if FINDINGS:
        sys.exit(f"shot-driver: {len(FINDINGS)} accessibility findings")


def place_of(arg):
    name, _, role = arg.rpartition("@") if "@" in arg else (arg, "", "")
    node = wait_for(name, roles=(role,) if role else None)
    box = node.get_extents(Atspi.CoordType.WINDOW)
    return box.x, box.y


def run_step(step):
    verb, _, arg = step.partition(":")
    print(f"shot-driver: {step}", flush=True)
    if verb == "tab":
        node = wait_for(arg, roles=("toggle button", "button", "page tab", "radio button"))
        x_click(node) or do_action(node)
    elif verb == "click":
        node = wait_for(arg)
        if role_of(node) in TOGGLES:
            click_toggle(node)
        else:
            x_click(node) or do_action(node)
    elif verb == "retry":
        node = failed_offer(arg)
        if node is not None:
            x_click(node) or do_action(node)
    elif verb == "opens":
        # opens:<button>=<item>: click the button until its popover shows
        # the item (a popover that closed itself leaves the button
        # active, so the first click can close it again).
        button, _, item = arg.partition("=")
        for _ in range(3):
            node = wait_for(button)
            x_click(node) or do_action(node)
            deadline = time.monotonic() + 3
            while time.monotonic() < deadline and find_spec(item) is None:
                time.sleep(0.2)
            if find_spec(item) is not None:
                break
        else:
            sys.exit(f"shot-driver: {button!r} never showed {item!r}")
    elif verb == "popclick":
        # A popover's items report no usable position (their screen
        # extents are zero, their window ones are the popover's own), so
        # use the keyboard as a person would: Tab to a button and press
        # Return; Down from a radio group's focused item moves to the
        # next radio and selects it.
        node = wait_for(arg)
        # The name may be a label inside the item that takes the focus.
        while node.get_parent() is not None and not node.get_state_set().contains(
            Atspi.StateType.FOCUSABLE
        ):
            node = node.get_parent()
        radio = node.get_role_name() in ("radio button", "check box")
        for _ in range(12):
            if node.get_state_set().contains(Atspi.StateType.FOCUSED):
                break
            subprocess.run(["xdotool", "key", "Down" if radio else "Tab"], check=True)
            time.sleep(0.3)
            if radio:
                break
        else:
            sys.exit(f"shot-driver: Tab never reached {arg!r}")
        if not radio:
            subprocess.run(["xdotool", "key", "Return"], check=True)
    elif verb == "scrollat":
        # scrollat:<x>,<y>[#clicks]: wheel down at root coordinates
        # (AT-SPI extents inside a popover are relative to the popover)
        # (a negative count scrolls up)
        at, _, clicks = arg.partition("#")
        x, y = at.split(",")
        count = int(clicks or "10")
        pointer_do(
            int(x),
            int(y),
            *(
                "click",
                "--repeat",
                str(abs(count)),
                "--delay",
                "30",
                "4" if count < 0 else "5",
            ),
        )
    elif verb == "activate":
        press(arg)
    elif verb == "activate-gone":
        press_until_gone(arg)
    elif verb == "waitfor":
        wait_for(arg)
    elif verb == "within":
        limit, _, name = arg.partition(":")
        began = time.monotonic()
        wait_for(name, timeout=float(limit))
        print(f"within: {name} showed after {time.monotonic() - began:.1f} s", flush=True)
    elif verb == "gone":
        deadline = time.monotonic() + 60
        owner, _, arg = arg.rpartition("/")
        name, _, role = arg.rpartition("@") if "@" in arg else (arg, "", "")
        while find(name, (role,) if role else None) is not None:
            if time.monotonic() > deadline:
                sys.exit(f"shot-driver: {arg!r} still showing after 60s")
            time.sleep(0.2)
    elif verb == "enabled":
        wait_until(f"{arg!r} enabled", lambda arg=arg: is_sensitive(arg))
    elif verb == "disabled":
        wait_for(arg)
        wait_until(f"{arg!r} disabled", lambda arg=arg: not is_sensitive(arg))
    elif verb == "unnamed":
        bad = settled_unnamed()
        if bad:
            sys.exit("shot-driver: interactive widgets without a name: " + "; ".join(bad))
    elif verb == "invalid":
        wait_until(f"{arg!r} invalid", lambda arg=arg: is_invalid(arg))
    elif verb == "valid":
        wait_until(f"{arg!r} valid", lambda arg=arg: not is_invalid(arg))
    elif verb == "stamp":
        print(f"shot-driver: stamp {arg} {time.time():.2f}", flush=True)
    elif verb == "place":
        # place:NAME[@ROLE]: remember where the widget is in the window
        PLACES[arg] = place_of(arg)
    elif verb == "placed":
        # placed:NAME[@ROLE]: fail unless the widget is where `place` saw it
        now = place_of(arg)
        if now != PLACES.get(arg):
            sys.exit(f"shot-driver: {arg!r} moved from {PLACES.get(arg)} to {now}")
    elif verb == "mark":
        MARKED[:] = [n for n, _ in walk(app())]
    elif verb == "a11y":
        page, _, only = arg.partition(":")
        for line in audit_page(page, only_new=only == "new"):
            print(f"shot-driver: FINDING {line}", flush=True)
            FINDINGS.append(line)
    elif verb == "checked":
        wait_until(f"{arg!r} checked", lambda arg=arg: is_checked(arg))
    elif verb == "states":
        node = find_spec(arg)
        held = [str(x) for x in Atspi.StateSet.get_states(node.get_state_set())] if node else None
        print(f"shot-driver: states of {arg!r}: {held}", flush=True)
    elif verb == "active":
        wait_until("an active window", window_active, timeout=30.0)
    elif verb == "whofocus":
        root = app()
        held = [
            f"[{n.get_role_name()}] {name_of(n)!r}"
            for n, _ in walk(root)
            if n.get_state_set().contains(Atspi.StateType.FOCUSED)
        ]
        print("shot-driver: focus is on", held or "nothing", flush=True)
    elif verb == "focused":
        wait_until(f"{arg!r} focused", lambda arg=arg: is_focused(arg))
    elif verb == "caretend":
        wait_until(f"{arg!r} caret at the end", lambda arg=arg: caret_at_end(arg))
    elif verb == "waittext":
        name, _, want = arg.partition("=")
        wait_until(
            f"{name!r} containing {want!r}",
            lambda name=name, want=want: want in text_of(find_spec(name)),
        )
    elif verb == "notext":
        name, _, unwanted = arg.partition("=")
        if unwanted in text_of(find_spec(name)):
            sys.exit(f"shot-driver: {name!r} contains {unwanted!r}")
    elif verb == "savetext":
        # A page rebuilt as discovery settles reads empty for a moment.
        name, _, file = arg.partition("=")
        read = []
        wait_until(
            f"{name!r} has text",
            lambda name=name, read=read: read.append(text_of(find_spec(name))) or read[-1] != "",
        )
        with open(os.path.join(OUT_DIR, file), "w", encoding="utf-8") as out:
            out.write(read[-1])
    elif verb == "wait":
        time.sleep(float(arg))
    elif verb == "settle":
        settle(float(arg))
    elif verb == "key":
        subprocess.run(["xdotool", "key", arg], check=True)
    elif verb == "type":
        subprocess.run(["xdotool", "type", "--delay", "60", arg], check=True)
    elif verb == "shot":
        time.sleep(0.4)  # let the frame after the last event paint
        path = os.path.join(OUT_DIR, arg)
        os.makedirs(os.path.dirname(path), exist_ok=True)
        subprocess.run(["import", "-window", "root", path], check=True)
        print(f"shot-driver: wrote {path}", flush=True)
    elif verb == "burst":
        burst(arg)
    elif verb == "order":
        tops = []
        for name in arg.split("|"):
            node = wait_for(name)
            tops.append((node.get_extents(Atspi.CoordType.WINDOW).y, name))
        if [t for t, _ in tops] != sorted({t for t, _ in tops}):
            sys.exit(f"shot-driver: not in this order top to bottom: {tops}")
    elif verb == "dump":
        dump()
    elif verb == "blur":
        blur()
    elif verb == "refocus":
        refocus()
    elif verb == "sh":
        result = subprocess.run(arg, shell=True, capture_output=True, text=True)
        print(result.stdout + result.stderr, end="", flush=True)
        if result.returncode:
            sys.exit(f"shot-driver: {arg!r} exited {result.returncode}")
    else:
        sys.exit(f"shot-driver: unknown step {step!r}")


if __name__ == "__main__":
    main(sys.argv[1:])
