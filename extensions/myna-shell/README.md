# myna-shell — GNOME Shell overlay host for the myna dictation HUD

A thin GNOME Shell extension that hosts the **myna-hud** renderer
application as a focus-safe overlay (feature 004). It does **not** draw the
HUD or consume `com.canonical.Myna.Dictation` itself — the standalone
`myna-hud` binary (see `client/myna-hud`) does both. This extension:

- runs the renderer for exactly as long as the daemon owns
  `com.canonical.Myna.Dictation`, watching the name and starting/stopping with
  it (XH14) — the HUD draws that interface and nothing else, and as a snap
  *app* rather than a service an idle one is both unreachable by
  `snap stop myna` and enough to block `snap install`/`refresh`,
- launches the renderer through `Meta.WaylandClient` (the Mutter 14–15
  `new()` + `spawnv()` API on Shell 46–48, or `new_subprocess()` on Shell
  49–51, so the child inherits the compositor's Wayland socket). When the
  Shell itself is confined (Core Desktop: the Shell is a snap app),
  `snap run` cannot start the renderer — snap-confine's
  `setns(CLONE_NEWNS)` is denied by the seccomp filter the caller
  inherited — so the extension asks snapd's privileged desktop launcher
  (`io.snapcraft.PrivilegedDesktopLauncher`, the same path a desktop-file
  Exec takes) to start the myna snap's HUD entry instead, and adopts the
  window by sandboxed app id (`get_sandboxed_app_id()`); the renderer's
  `com.canonical.Myna.Hud` name then drives supervision instead of a
  subprocess handle,
- adopts its window (`owns_window` → DOCK type, hidden from the window
  list, on all workspaces, above normal windows, never focused),
- positions it bottom-centre of the primary work area (and keeps it clear
  of an auto-hide bottom dash-to-dock via `Main.layoutManager.dashToDockStruts`),
- sets the clipboard for the daemon's Clipboard output (`clipboard.js`), which
  a confined, unfocused process cannot do itself,
- supervises it (respawn on unexpected exit with bounded backoff, terminated
  when the daemon goes),
- owns the "a pill is coming" registration (`registration.js`): it calls the
  daemon's `RegisterClient` when the name appears, before it spawns the
  renderer, and `UnregisterClient` when it gives up on the renderer or is
  disabled. The renderer takes seconds to register itself, and the daemon
  falls back to notifications only while no client is registered; the daemon
  prunes a vanished host by its unique name and forgets all registrations when
  it restarts, so neither needs an explicit call.

The HUD pill itself, its level indicators, reduced-motion and contrast
handling, lab and simulator modes all live in `client/myna-hud`. Contract
and design history: `specs/004-gnome-shell-indicator/`.

## Install

The myna-config deb installs it (see Distribution). For development,
`make build-extension` packs a sideload tarball and prints how to install it;
by hand:

```sh
UUID=myna-shell@canonical.com
mkdir -p ~/.local/share/gnome-shell/extensions/$UUID
cp extensions/myna-shell/*.js extensions/myna-shell/metadata.json \
   ~/.local/share/gnome-shell/extensions/$UUID/
gnome-extensions enable $UUID
```

That `~/.local` copy shadows the deb's on Noble and Resolute. On Stonking the
Ubuntu session enables this uuid through its session mode and skips a user
copy of it, so a dev copy must go to
`/usr/share/ubuntu/gnome-shell/extensions/$UUID` instead (first in
`XDG_DATA_DIRS`, owned by no package). A copy or symlink at
`/usr/share/gnome-shell/extensions/$UUID` stops winning once the deb is in.
Check which copy runs with the journal's `already installed in` line or
`GetExtensionInfo`'s `path`, not `gnome-extensions info`, whose State reads
INACTIVE for a session-mode extension that is running.

The renderer is launched beside the daemon that owns the bus name, which
publishes how it is packaged in its `Packaging` property: the command it
names (`snap run myna.hud` for a snap daemon, `flatpak run --command=myna-hud
ID` for a Flatpak one), snapd's privileged desktop entry for a snap daemon
under a confined Shell (the myna snap ships `snap/gui/hud.desktop` and snapd
publishes it as `myna_hud.desktop`), or `myna-hud` on the `PATH` for a native
daemon. A daemon that publishes no `Packaging` is a release older than the
property, which was always the snap. `$MYNA_HUD_BINARY` (a locally built
binary) overrides all of them for development. If none resolves, the
extension logs once and stays dormant — it never crash-loops. A renderer
that is found but keeps failing is retried for as long as the daemon is up:
five fast retries, then every 30 s doubling to 5 min, logged once.

The privileged path is also why the renderer needs a desktop entry for a
shell it is not started by: snapd starts it from outside the Shell's
sandbox, so the extension cannot own its Wayland client. It identifies the
window by the renderer's sandboxed app id at `window-created` (before the
first map, when a DOCK type still prevents the focus grab) and watches its
`com.canonical.Myna.Hud` name for liveness. A renderer left running from an
earlier dictation is reused, not duplicated.

Because the Shell cannot signal a snapd-owned process across snap labels,
the renderer exposes a `quit` action on its `GtkApplication`
(`org.gtk.Actions.Activate("quit", [], {})` at `/com/canonical/Myna/Hud`),
and the extension activates it before dropping its supervision. The
session snap's `dbus-myna-hud-client` plug is the client edge; the image
gadget connects it to `myna:hud`. Disabling the extension (or the Shell
shutting down) activates the action and then waits for
`com.canonical.Myna.Hud` to vanish, so the user's "off" really stops the
renderer; a renderer that predates the action is left to the bounded wait
and logged.

GNOME Shell on Wayland does not hot-reload extension JS — after copying an
update, `gnome-extensions disable "$UUID" && gnome-extensions enable "$UUID"`
only refreshes `metadata.json`; a **log out / log back in** is required to
load changed module code. To iterate on the renderer without the extension,
run `client/myna-hud` directly (`--lab` for a standalone HUD, `--serve-dbus`
to publish a simulated `com.canonical.Myna.Dictation`).

## What the hosted overlay shows

Driven entirely by `com.canonical.Myna.Dictation` (served by `myna-desktop`):

- **Idle**: nothing — push-to-talk, no persistent overlay.
- **Loading / Recording / Transcribing / Finishing**: a bottom-centre pill
  with a filled mic icon and a state label.
- **Recoverable notice** (e.g. "No speech detected"): a non-blocking pill
  that auto-dismisses after ~3.5 s; a new session can start immediately.
- **Critical error** (e.g. "Microphone unavailable"): a persistent pill with
  a mic-with-slash icon that does not clear on a timer — the client resolves
  it by publishing a different state.
- **Audio level**: calibrated to real speech levels, shown as a level bar in
  the desktop's accent colour (the default) or, with the `hud-style` setting
  at `vumeter`, a segmented green/yellow/red meter. While the model loads or
  the session finishes, a block travels back and forth instead, more slowly
  under reduced motion. At `ribbon` it is an accent-coloured GPU wave that
  unfolds on session start, flows with the voice and morphs into travelling
  dots on stop; a flat line under reduced motion.

## Live captions

The extension draws one box per setup in the daemon's `Captions` property
(the setups switched on), on Wayland and X11, above every window
fullscreen ones included (it is shell chrome, not a window). Settled words
are white, the recogniser's guess grey, unless the user chose a look. Boxes are click-through and never
take focus.

Each box has the prototype's handles (`client/myna-captions`): a pill above
it, always drawn and dim, that is the title ("<source> · <stream>" from the
caption's optional `source` and `stream`, else the setup's name) and the
drag handle; the pointer on the pill reveals a round close button and an
L-shaped resize corner, and a 100 ms poll runs only while they are shown,
to see the pointer leave (a stage event filter sees no motion once a
focused client is under it). Resizing sets the width and the number of
lines, never the font. A message (a closed tab, an unavailable setup) is
shown whole, however many lines it wraps to. A box is drawn only
while the caption's `playing` flag is true, the daemon's word that sound
flows from the source. A paused or closed source keeps its last words for
5 s, then the box fades out and comes back with sound; the look's `fade`
(`false` from the user's setting) keeps them until then. A problem shows
in a box only while sound flows. A step that cannot run is said once, as a line above the words, from the caption's `notice`. A daemon that sends no `playing` gets the
older behaviour: boxes always drawn, the waiting message after 5 s.

Close hides that box; its captions go on. It comes back once its setup is
switched off and on again.

- A box is placed by fractions of its monitor and sized by a width fraction
  and a line count, stored per setup in
  `~/.config/myna-shell/captions-layout.json`; before a first move, boxes
  stack bottom-centre above the HUD pill and the draft bubble.
- `CaptionsLook` carries the look the user chose in Settings, as JSON of
  only the parts they set (`font`, `opacity` 0 to 1, `tint`, `fade`) and the colours
  the daemon picked for the words on that tint (`ink`, `tentative`,
  `shadow`). `captionsLook.js` turns it into styles: nothing set is the
  overlay's own look, pixel for pixel; the font description's family,
  weight, style and size all apply, in points so the desktop's text scaling
  still scales it, and the box heights follow the new line height. The tint
  colours the box and the title pill, and the words stay opaque on a halo
  of the shadow colour. A daemon without the property leaves the look alone.
- The box says nothing by itself; a screen reader reads it by flat review.

## Layout

- `captionsPlace.js` / `captionsOverlay.js` - the captions: pure parsing,
  wording and placement logic, and the St boxes that draw them.
- `captionsStore.js` - where boxes were left, read back at the next login.

- `extension.js` — entry point: wires the host.
- `host.js` — the stateful glue: spawn, adopt, dock-type, position,
  supervise. Composes the pure modules below.
- `clipboard.js` — owns the clipboard for the daemon's Clipboard output: on
  a `ClipboardRequest` id it fetches the text once with `TakeClipboard(id)`,
  sets `St.Clipboard` and answers `ClipboardOwned(id, ok)`. Runs on Wayland
  and X11 alike; the text is never broadcast.
- `place.js` — pure placement math (bottom-centre + shrink-above-dock).
- `hoverFade.js` — pure hover fade: tests the pointer against the pill where
  it is placed, never where it was adopted (0,0).
- `resolve.js` — pure launch resolution (`$MYNA_HUD_BINARY` → the
  daemon's published packaging).
- `snapAdapter.js` — everything the extension knows about the snap.
- `respawn.js` — pure respawn policy (fast backoff, then a slow capped retry).
- `dockStrutsConsumer.js` — follows `Main.layoutManager.dashToDockStruts`
  (the dash-to-dock reserved-extent export) so the pill is never covered by
  an auto-hide bottom dock.
- `metadata.json` — declares Shell 46–51.
- `test/*.test.js` — headless GJS contract tests (`gjs -m test/<name>.test.js`)
  for the pure modules above; no Shell needed.

## Compositor behaviour

- **Launch through `Meta.WaylandClient`** so the renderer inherits the
  compositor's Wayland socket (the child connects via `WAYLAND_SOCKET`, the
  normal path for a confined GTK app) and its window can be adopted with
  `owns_window`. Shell 46–48 construct the trusted client then call
  `spawnv()`; Shell 49–51 use `new_subprocess()`. Mutter 17 moved dock
  typing and window-list hiding from the trusted client to `Meta.Window`, so
  the host selects the available method at map time.
- **Adoption on `map`** (the `window_manager` signal DIN uses), with
  `owns_window` guarded against the X11-window exception; a window that
  unmaps at idle and re-maps is re-adopted, and an `unmanaged` handler
  clears tracking so the fresh window is adopted rather than rejected.
- **Focus safety**: the adopted window is DOCK-typed (mutter forces
  `takes_focus = FALSE`), never focused on map, and the renderer's surface
  input region is empty in every state — typing into the focused
  application is never interrupted.
- **Overview**: the window's actor is reparented into
  `Main.layoutManager.uiGroup` while the overview shows, so the HUD persists
  over it (the dock mechanism).
- **No synchronous work on the main loop** that isn't drawing; all signal
  handlers are owner-tracked via `connectObject`/`disconnectObject`, so
  teardown cannot leak.

The live compositor behaviour (dock typing, focus safety, click-through,
repositioning) is verified on hardware, not headlessly — the pure modules
are unit-tested, and the integration is exercised by the on-hardware run
(T125 / `specs/004-gnome-shell-indicator/quickstart.md`).

## Testing

Before changing the host, review the feature's
[`extension-best-practices.md`](../../specs/004-gnome-shell-indicator/extension-best-practices.md).
It is a vendored snapshot of the maintained
[GJS Guide best-practices Markdown](https://gitlab.gnome.org/World/javascript/gjs-guide/-/raw/main/docs/extensions/review-guidelines/best-practices.md).
The documented Mutter API transitions in `mutterCompat.js` (the Shell 49
trusted-client move and the Shell 48 cursor-tracker accessor move) are the
intentional exception to its default prohibition on optional API checks.

Also run [`shexli`](https://pypi.org/project/shexli/) from the extension root:

```sh
shexli "$PWD"
```

The review baseline documents the expected in-tree exemptions: `EGO-P-007`
for standalone test modules and `EGO-M-004` for the intentional Shell 46–51
support range. Investigate every other finding before merging. CI runs the
same JSON gate and publishes its accepted/actionable finding summary.

```sh
cd extensions/myna-shell
test/run-suite.sh          # everything below, in one go
```

`test/run-suite.sh` runs the pure GJS contract suites (`test/*.test.js`),
which need nothing but `gjs`. It runs in CI as `make test-extension`, in its
own Workshop (`.workshop/myna-shell.yaml`).

`test/next-shell.sh` runs the same suite inside a throwaway LXD container of
Ubuntu 26.10 (Shell 51), since the workshop base only reaches Shell 50.
`make test-extension-next`; CI runs it as `extension-next`,
`continue-on-error` — it tracks a development series, so it reports without
gating a merge on someone else's upload.

Geometry, colour, focus safety and the dock interaction stay
manual-acceptance; see `specs/004-gnome-shell-indicator/quickstart.md`.

## Out of scope

Text injection, model/mic selection, translation, transcript display, and
screen-reader announcements (tracked separately) are out of scope for this
extension; the HUD rendering itself is the `myna-hud` application, not this
extension.

## Distribution

The myna-config deb installs the extension as a system copy under
`/usr/share/gnome/gnome-shell/extensions` on every series it builds for
(Noble, Resolute, Stonking). gnome-shell takes the first copy of a uuid in
`XDG_DATA_DIRS` order, and `/usr/share/gnome` precedes `/usr/share`, so on
Stonking it shadows the copy in `gnome-shell-ubuntu-extensions` with no file
overlap. Myna Settings enables it during onboarding where the session mode
does not. The in-tree copy is for development only (see Install).
extensions.gnome.org is not a channel.
